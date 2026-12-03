//! ORM patterns behind slow pages that look fine in a diff:
//! - lazy associations read per row: Hibernate/JPA (Java, Kotlin), Entity
//!   Framework with lazy-loading proxies, Laravel Eloquent;
//! - queries that load a whole table.
//!
//! The mapping is read from the repository (entity annotations, navigation
//! properties, relation methods), so `owner.getPets()` in a loop is reported
//! only when `pets` is a lazy association, and not when the query that
//! produced the rows fetches it (`JOIN FETCH`, `@EntityGraph`, `Include`,
//! `with`) or the mapping batches it (`@BatchSize`, `SUBSELECT`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::blindspots::{
    code_only, ext, is_source, is_test_path, loop_bodies, CallKind, QueryInLoop,
};
use crate::cheating::FileVersions;
use crate::diff::ChangedLines;

/// A lazily loaded association, and how code reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Lazy {
    /// The entity's names, `|`-separated: the class and the interfaces it
    /// implements, which code often uses instead (`OrderImpl|Order`).
    entity: String,
    field: String,
    framework: &'static str,
}

fn capitalised(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

static JPA_FIELD: LazyLock<Option<Regex>> = LazyLock::new(|| {
    // `private Set<Pet> pets = new HashSet<>();`
    Regex::new(r"^\s*(?:(?:private|protected|public|final|transient)\s+)*[\w<>,.?\[\]\s]+?\s+(\w+)\s*(?:=[^;]*)?;").ok()
});
static KT_PROPERTY: LazyLock<Option<Regex>> =
    // `val pets: MutableSet<Pet>`, also after an annotation on the same line
    LazyLock::new(|| Regex::new(r"\b(?:val|var)\s+(\w+)\s*:").ok());
static JPA_CLASS: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\bclass\s+(\w+)").ok());

/// A JPA association as the mapping declares it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Association {
    entity: String,
    field: String,
    lazy: bool,
    to_one: bool,
    /// `@BatchSize` or `SUBSELECT`: not a query per row.
    batched: bool,
}

static JPA_GETTER: LazyLock<Option<Regex>> = LazyLock::new(|| {
    // `public Set<Pet> getPets() {`, mapped with property access
    Regex::new(r"^\s*(?:(?:public|protected)\s+)?[\w<>,.?\[\]\s]+?\s+(?:get|is)([A-Z]\w*)\s*\(\s*\)\s*\{?\s*$").ok()
});

fn decapitalised(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_lowercase().chain(c).collect())
        .unwrap_or_default()
}

fn association(entity: &str, field: String, mapping: &str) -> Option<Association> {
    let to_many = mapping.contains("@OneToMany") || mapping.contains("@ManyToMany");
    let to_one = mapping.contains("@ManyToOne") || mapping.contains("@OneToOne");
    if !to_many && !to_one {
        return None;
    }
    Some(Association {
        entity: entity.to_owned(),
        field,
        lazy: (to_many && !mapping.contains("FetchType.EAGER"))
            || (to_one && mapping.contains("FetchType.LAZY")),
        to_one,
        batched: mapping.contains("@BatchSize") || mapping.contains("SUBSELECT"),
    })
}

/// The associations an annotated entity maps, on fields or on getters.
fn jpa_associations(path: &str, src: &str) -> Vec<Association> {
    let kotlin = ext(path) == "kt";
    let field_re = if kotlin {
        KT_PROPERTY.as_ref()
    } else {
        JPA_FIELD.as_ref()
    };
    let (Some(field_re), Some(class_re), Some(getter_re)) =
        (field_re, JPA_CLASS.as_ref(), JPA_GETTER.as_ref())
    else {
        return Vec::new();
    };
    if !src.contains("@Entity") {
        return Vec::new();
    }
    let Some(class) = class_re.captures(src).map(|c| c[1].to_owned()) else {
        return Vec::new();
    };
    let mut names = vec![class];
    if let Some(c) = IMPLEMENTS.as_ref().and_then(|r| r.captures(src)) {
        names.extend(
            c[1].split(',')
                .map(|i| i.split('<').next().unwrap_or("").trim().to_owned())
                .filter(|i| i.chars().next().is_some_and(char::is_uppercase)),
        );
    }
    let entity = names.join("|");
    let lines: Vec<&str> = src.lines().collect();
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        if t.is_empty() || (t.starts_with('@') && !kotlin) {
            continue;
        }
        let name = field_re
            .captures(line)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_owned())
            .or_else(|| {
                (!kotlin)
                    .then(|| getter_re.captures(line))
                    .flatten()
                    .map(|c| decapitalised(&c[1]))
            });
        let Some(name) = name else {
            continue;
        };
        // The annotations right above the field or getter.
        let mut block = String::new();
        for prev in lines[..i].iter().rev() {
            let p = prev.trim();
            let another_property = kotlin && field_re.is_match(p);
            if p.is_empty()
                || p.ends_with(';')
                || p.ends_with('{')
                || p.ends_with('}')
                || another_property
            {
                break;
            }
            block.insert_str(0, p);
            block.insert(0, ' ');
        }
        // Kotlin constructor properties carry their annotations on the same line.
        block.push_str(t);
        if let Some(a) = association(&entity, name, &block) {
            out.push(a);
        }
    }
    out
}

static IMPLEMENTS: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"class\s+\w+[^{]*?\bimplements\s+([^{]+)\{").ok());

static ORM_ENTITY: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r#"(?s)<entity\s[^>]*class="(?:[\w$]+\.)*([\w$]+)"[^>]*>(.*?)</entity>"#).ok()
});
static ORM_RELATION: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"<(one-to-many|many-to-many|many-to-one|one-to-one)\s([^>]*)>").ok()
});
static XML_ATTR: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"(\w+)\s*=\s*"([^"]*)""#).ok());

/// Associations mapped in `orm.xml` instead of annotations.
fn orm_xml_associations(src: &str) -> Vec<Association> {
    let (Some(entity_re), Some(rel_re), Some(attr_re)) = (
        ORM_ENTITY.as_ref(),
        ORM_RELATION.as_ref(),
        XML_ATTR.as_ref(),
    ) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in entity_re.captures_iter(src) {
        for r in rel_re.captures_iter(&e[2]) {
            let attrs: BTreeMap<String, String> = attr_re
                .captures_iter(&r[2])
                .map(|a| (a[1].to_owned(), a[2].to_owned()))
                .collect();
            let Some(name) = attrs.get("name") else {
                continue;
            };
            let to_one = r[1].ends_with("to-one");
            let fetch = attrs.get("fetch").map(|f| f.to_ascii_uppercase());
            out.push(Association {
                entity: e[1].to_owned(),
                field: name.clone(),
                lazy: if to_one {
                    fetch.as_deref() == Some("LAZY")
                } else {
                    fetch.as_deref() != Some("EAGER")
                },
                to_one,
                batched: false,
            });
        }
    }
    out
}

fn all_jpa(sources: &[(String, String)]) -> Vec<Association> {
    let mut out = Vec::new();
    for (path, src) in sources {
        if path.ends_with("orm.xml") {
            out.extend(orm_xml_associations(src));
        } else if matches!(ext(path), "java" | "kt") {
            out.extend(jpa_associations(path, src));
        }
    }
    out
}

/// JPA associations that load lazily, one query per row when read in a loop.
#[cfg(test)]
fn jpa_lazy(path: &str, src: &str) -> Vec<Lazy> {
    jpa_associations(path, src)
        .into_iter()
        .filter(|a| a.lazy && !a.batched)
        .map(|a| Lazy {
            entity: a.entity,
            field: a.field,
            framework: "jpa",
        })
        .collect()
}

static EF_NAV: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"public\s+virtual\s+(?:(?:ICollection|IList|List|IEnumerable|ISet|HashSet)<(\w+)>|(\w+))\??\s+(\w+)\s*\{\s*get;").ok()
});
static EF_DBSET: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"DbSet<(\w+)>").ok());

/// Entity Framework navigation properties, lazy only with lazy-loading
/// proxies switched on.
fn ef_lazy(sources: &[(String, String)]) -> Vec<Lazy> {
    let (Some(nav), Some(dbset)) = (EF_NAV.as_ref(), EF_DBSET.as_ref()) else {
        return Vec::new();
    };
    let cs: Vec<&(String, String)> = sources.iter().filter(|(p, _)| ext(p) == "cs").collect();
    if !cs.iter().any(|(_, s)| s.contains("UseLazyLoadingProxies")) {
        return Vec::new();
    }
    let entities: BTreeSet<String> = cs
        .iter()
        .flat_map(|(_, s)| dbset.captures_iter(s).map(|c| c[1].to_owned()))
        .collect();
    let mut out = Vec::new();
    for (_, src) in &cs {
        let Some(owner) = JPA_CLASS
            .as_ref()
            .and_then(|r| r.captures(src))
            .map(|c| c[1].to_owned())
        else {
            continue;
        };
        for c in nav.captures_iter(src) {
            let target = c.get(1).or_else(|| c.get(2)).map_or("", |m| m.as_str());
            if entities.contains(target) {
                out.push(Lazy {
                    entity: owner.clone(),
                    field: c[3].to_owned(),
                    framework: "ef",
                });
            }
        }
    }
    out
}

static ELOQUENT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"function\s+(\w+)\s*\([^)]*\)[^{]*\{\s*return\s+\$this->(?:hasMany|hasOne|belongsTo|belongsToMany|morphMany|morphOne|morphTo|morphToMany|hasManyThrough|hasOneThrough)\(").ok()
});

/// Eloquent relations, which load on first access as a property.
fn eloquent_lazy(path: &str, src: &str) -> Vec<Lazy> {
    let Some(re) = ELOQUENT.as_ref() else {
        return Vec::new();
    };
    let entity = JPA_CLASS
        .as_ref()
        .and_then(|r| r.captures(src))
        .map(|c| c[1].to_owned())
        .unwrap_or_default();
    re.captures_iter(src)
        .filter(|_| !path.is_empty())
        .map(|c| Lazy {
            entity: entity.clone(),
            field: c[1].to_owned(),
            framework: "eloquent",
        })
        .collect()
}

static SQLA_CLASS: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^class\s+(\w+)\s*\(").ok());
static SQLA_REL: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^\s+(\w+)\s*(?::[^=]+)?=\s*(?:\w+\.)?relationship\(").ok());

/// SQLAlchemy relationships that load on access: the default (`select`)
/// and `dynamic`/`write_only`, which query on every use; not `joined`,
/// `selectin`, `subquery`, `immediate`, `raise` or `noload`.
fn sqlalchemy_lazy(src: &str) -> Vec<Lazy> {
    let (Some(class_re), Some(rel_re)) = (SQLA_CLASS.as_ref(), SQLA_REL.as_ref()) else {
        return Vec::new();
    };
    if !src.contains("relationship(") {
        return Vec::new();
    }
    let lines: Vec<&str> = src.lines().collect();
    let mut out = Vec::new();
    let mut class = String::new();
    for (i, line) in lines.iter().enumerate() {
        if let Some(c) = class_re.captures(line) {
            class = c[1].to_owned();
            continue;
        }
        let Some(c) = rel_re.captures(line) else {
            continue;
        };
        // The call may span lines: read to its closing bracket.
        let mut call = String::new();
        let mut depth = 0i32;
        'outer: for l in &lines[i..] {
            for ch in l.chars() {
                call.push(ch);
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            break 'outer;
                        }
                    }
                    _ => {}
                }
            }
            call.push('\n');
        }
        let eager = [
            "joined",
            "selectin",
            "subquery",
            "immediate",
            "raise",
            "noload",
        ]
        .iter()
        .any(|m| call.contains(&format!("lazy=\"{m}")) || call.contains(&format!("lazy='{m}")))
            || call.contains("lazy=False");
        if !eager && !class.is_empty() {
            out.push(Lazy {
                entity: class.clone(),
                field: c[1].to_owned(),
                framework: "sqlalchemy",
            });
        }
    }
    out
}

static FETCHING_METHOD: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(\w+)\s*\(").ok());

/// Repository methods whose query fetches associations: annotated with
/// `@EntityGraph`, or with a `@Query` that uses `JOIN FETCH`.
fn fetching_methods(sources: &[(String, String)]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(name) = FETCHING_METHOD.as_ref() else {
        return out;
    };
    for (path, src) in sources {
        if !matches!(ext(path), "java" | "kt") {
            continue;
        }
        let lines: Vec<&str> = src.lines().collect();
        for (i, l) in lines.iter().enumerate() {
            let lower = l.to_ascii_lowercase();
            if !(l.contains("@EntityGraph")
                || (lower.contains("@query") && lower.contains("join fetch")))
            {
                continue;
            }
            // The declaration follows the annotations.
            for d in lines.iter().skip(i + 1).take(6) {
                let d = d.trim();
                if d.starts_with('@') || d.starts_with('"') || d.starts_with('+') {
                    continue;
                }
                if let Some(c) = name.captures(d) {
                    out.insert(c[1].to_owned());
                    break;
                }
            }
        }
    }
    out
}

/// Text near a loop that means its rows were fetched with the association.
fn fetched_before(lines: &[&str], loop_line: u32, fetching: &BTreeSet<String>) -> bool {
    let from = (loop_line as usize).saturating_sub(16);
    lines[from..(loop_line as usize).min(lines.len())]
        .iter()
        .any(|l| {
            let lower = l.to_ascii_lowercase();
            lower.contains("join fetch")
                || l.contains("joinedload(")
                || l.contains("selectinload(")
                || l.contains("subqueryload(")
                || l.contains("contains_eager(")
                || l.contains("Hibernate.initialize(")
                || l.contains(".Include(")
                || l.contains("->with(")
                || l.contains("::with(")
                || l.contains("->load(")
                || l.contains("->loadMissing(")
                || fetching.iter().any(|m| l.contains(&format!(".{m}(")))
        })
}

/// Lazy associations read inside loops on changed lines.
pub fn lazy_associations(
    files: &[FileVersions],
    changed: &ChangedLines,
    head_sources: &[(String, String)],
) -> Vec<QueryInLoop> {
    let mut lazy: Vec<Lazy> = all_jpa(head_sources)
        .into_iter()
        .filter(|a| a.lazy && !a.batched)
        .map(|a| Lazy {
            entity: a.entity,
            field: a.field,
            framework: "jpa",
        })
        .collect();
    for (path, src) in head_sources {
        match ext(path) {
            "php" => lazy.extend(eloquent_lazy(path, src)),
            "py" => lazy.extend(sqlalchemy_lazy(src)),
            _ => {}
        }
    }
    lazy.extend(ef_lazy(head_sources));
    if lazy.is_empty() {
        return Vec::new();
    }
    let fetching = fetching_methods(head_sources);
    let mut by_lang: BTreeMap<&str, Vec<(&Lazy, Regex)>> = BTreeMap::new();
    for l in &lazy {
        let (langs, pattern): (&[&str], String) = match l.framework {
            // `owner.getPets()`, or Kotlin's `owner.pets`
            "jpa" => (
                &["java", "kt"],
                format!(
                    r"\.(?:get{}\s*\(\s*\)|{}\b)",
                    regex::escape(&capitalised(&l.field)),
                    regex::escape(&l.field)
                ),
            ),
            "ef" => (&["cs"], format!(r"\.{}\b", regex::escape(&l.field))),
            "sqlalchemy" => (&["py"], format!(r"\.{}\b", regex::escape(&l.field))),
            _ => (&["php"], format!(r"->{}\b", regex::escape(&l.field))),
        };
        let Ok(re) = Regex::new(&pattern) else {
            continue;
        };
        for lang in langs {
            by_lang.entry(lang).or_default().push((l, re.clone()));
        }
    }
    // Each entity's name pattern, compiled once for all files.
    let entity_res: BTreeMap<&str, Option<Regex>> = lazy
        .iter()
        .map(|l| l.entity.as_str())
        .filter(|e| !e.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|e| {
            let alts = e
                .split('|')
                .map(regex::escape)
                .collect::<Vec<_>>()
                .join("|");
            (e, Regex::new(&format!(r"\b(?:{alts})\b")).ok())
        })
        .collect();
    let mut out = Vec::new();
    for f in files {
        let (Some(head), Some(touched)) = (&f.head, changed.files.get(&f.path)) else {
            continue;
        };
        if !is_source(&f.path) || is_test_path(&f.path) {
            continue;
        }
        let Some(candidates) = by_lang.get(ext(&f.path)) else {
            continue;
        };
        // Only associations of entities this file uses, each entity tested once.
        let mut uses: BTreeMap<&str, bool> = BTreeMap::new();
        let candidates: Vec<&(&Lazy, Regex)> = candidates
            .iter()
            .filter(|(l, _)| {
                l.entity.is_empty()
                    || *uses.entry(l.entity.as_str()).or_insert_with(|| {
                        entity_res
                            .get(l.entity.as_str())
                            .and_then(Option::as_ref)
                            .is_some_and(|r| r.is_match(head))
                    })
            })
            .collect();
        if candidates.is_empty() {
            continue;
        }
        let lines: Vec<&str> = head.lines().collect();
        let mut seen = BTreeSet::new();
        for (loop_line, start, end, col) in loop_bodies(&f.path, head) {
            if fetched_before(&lines, loop_line, &fetching) {
                continue;
            }
            for n in start..=end {
                if seen.contains(&n) || (!touched.contains(&n) && !touched.contains(&loop_line)) {
                    continue;
                }
                let Some(raw) = lines.get(n as usize - 1) else {
                    continue;
                };
                let mut code = code_only(raw, false);
                // The loop's header runs once.
                if n == start && col > 0 {
                    code = code.get(col..).unwrap_or("").to_owned();
                }
                let hit = candidates.iter().find(|(_, re)| {
                    re.find_iter(&code).any(|m| {
                        // A property read, not a call or an assignment to it.
                        let rest = code[m.end()..].trim_start();
                        m.as_str().ends_with(')')
                            || !(rest.starts_with('(')
                                || rest.starts_with("= ")
                                || rest.starts_with("=\t"))
                    })
                });
                if let Some((l, _)) = hit {
                    seen.insert(n);
                    out.push(QueryInLoop {
                        file: f.path.clone(),
                        line: n,
                        loop_line,
                        kind: CallKind::LazyLoad,
                        evidence: format!(
                            "{} ({}.{} loads lazily)",
                            raw.trim().chars().take(140).collect::<String>(),
                            l.entity.split('|').next().unwrap_or(""),
                            l.field
                        ),
                    });
                }
            }
        }
    }
    out
}

static REPO_DECL: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"interface\s+(\w+)\s*(?:extends|:)\s*[\w.]*(?:JpaRepository|CrudRepository|PagingAndSortingRepository|ListCrudRepository|ListPagingAndSortingRepository|Repository)\s*<\s*(\w+)\s*,").ok()
});
static LIST_METHOD: LazyLock<Option<Regex>> = LazyLock::new(|| {
    // Java `List<Owner> findByLastName(`, Kotlin `fun findByLastName(...): List<Owner>`
    Regex::new(r"(?:(?:List|Collection|Set|Page|Slice|Stream|Iterable)\s*<\s*(\w+)\s*>\s+(\w+)\s*\(|fun\s+(\w+)\s*\([^)]*\)\s*:\s*(?:List|MutableList|Collection|Set|Page|Slice|Stream|Iterable)<\s*(\w+)\s*>)").ok()
});

/// Spring Data list queries whose entity has EAGER single associations
/// (`@ManyToOne` and `@OneToOne` default to it): Hibernate loads each row's
/// associated record with a query of its own unless the query fetches it.
pub fn eager_list_loads(
    files: &[FileVersions],
    changed: &ChangedLines,
    head_sources: &[(String, String)],
) -> Vec<QueryInLoop> {
    let (Some(repo_re), Some(list_re)) = (REPO_DECL.as_ref(), LIST_METHOD.as_ref()) else {
        return Vec::new();
    };
    let mut eager: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for a in all_jpa(head_sources) {
        if a.to_one && !a.lazy && !a.batched {
            for name in a.entity.split('|') {
                eager
                    .entry(name.to_owned())
                    .or_default()
                    .push(a.field.clone());
            }
        }
    }
    if eager.is_empty() {
        return Vec::new();
    }
    // Repository type -> (entity, methods returning many rows).
    let mut repos: BTreeMap<String, (String, BTreeSet<String>)> = BTreeMap::new();
    for (path, src) in head_sources {
        if !matches!(ext(path), "java" | "kt") {
            continue;
        }
        for c in repo_re.captures_iter(src) {
            if !eager.contains_key(&c[2]) {
                continue;
            }
            let mut methods: BTreeSet<String> = ["findAll", "findAllById"].map(String::from).into();
            // Only queries returning this entity: `List<PetType> findPetTypes()`
            // on the pet repository loads pet types, not pets.
            methods.extend(list_re.captures_iter(src).filter_map(|m| {
                let (ty, name) = match (m.get(1), m.get(2)) {
                    (Some(t), Some(n)) => (t, n),
                    _ => (m.get(4)?, m.get(3)?),
                };
                (ty.as_str() == &c[2]).then(|| name.as_str().to_owned())
            }));
            repos.insert(c[1].to_owned(), (c[2].to_owned(), methods));
        }
    }
    if repos.is_empty() {
        return Vec::new();
    }
    let fetching = fetching_methods(head_sources);
    let names: Vec<&str> = repos.keys().map(String::as_str).collect();
    let alt = names
        .iter()
        .map(|n| regex::escape(n))
        .collect::<Vec<_>>()
        .join("|");
    let (Ok(java_var), Ok(kt_var)) = (
        Regex::new(&format!(r"\b({alt})\s+(\w+)\s*[;,)=]")),
        Regex::new(&format!(r"\b(\w+)\s*:\s*({alt})\b")),
    ) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for f in files {
        let (Some(head), Some(touched)) = (&f.head, changed.files.get(&f.path)) else {
            continue;
        };
        if !matches!(ext(&f.path), "java" | "kt") || is_test_path(&f.path) {
            continue;
        }
        // Variables holding a repository, from fields and parameters.
        let mut vars: BTreeMap<String, String> = BTreeMap::new();
        for c in java_var.captures_iter(head) {
            vars.insert(c[2].to_owned(), c[1].to_owned());
        }
        for c in kt_var.captures_iter(head) {
            vars.insert(c[1].to_owned(), c[2].to_owned());
        }
        for (i, raw) in head.lines().enumerate() {
            let n = i as u32 + 1;
            if !touched.contains(&n) || raw.to_ascii_lowercase().contains("join fetch") {
                continue;
            }
            let code = code_only(raw, false);
            for (var, repo) in &vars {
                let Some((entity, methods)) = repos.get(repo) else {
                    continue;
                };
                let Ok(call) = Regex::new(&format!(r"\b{}\.(\w+)\s*\(", regex::escape(var))) else {
                    continue;
                };
                let Some(method) = call.captures(&code).map(|c| c[1].to_owned()) else {
                    continue;
                };
                if !methods.contains(&method) || fetching.contains(&method) {
                    continue;
                }
                let fields = eager.get(entity).cloned().unwrap_or_default();
                out.push(QueryInLoop {
                    file: f.path.clone(),
                    line: n,
                    loop_line: n,
                    kind: CallKind::EagerPerRow,
                    evidence: format!(
                        "{} ({entity}.{} is EAGER: a query per row unless fetched)",
                        raw.trim().chars().take(120).collect::<String>(),
                        fields.join(", ")
                    ),
                });
                break;
            }
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnboundedQuery {
    pub file: String,
    pub line: u32,
    pub evidence: String,
}

static UNBOUNDED: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        // Spring Data without a Pageable
        r"\.findAll\(\s*\)",
        // Django querysets evaluated whole
        r"\b(list|len|sorted|set|tuple)\(\s*[\w.]*\.objects\.all\(\)\s*\)",
        r"^\s*for\s+\w+\s+in\s+[\w.]*\.objects\.all\(\)\s*:",
        // ActiveRecord, Eloquent
        r"\b[A-Z]\w*\.all\.(each|map|to_a|select|collect|sort_by|group_by)\b",
        r"\b[A-Z]\w*::all\(\)",
        // Prisma, TypeORM, Mongoose without a filter or limit
        r"\.findMany\(\s*\)",
        r"\b\w*(Repository|repository|Repo|repo)\w*\.find\(\s*\)",
        r"\b[A-Z]\w*\.find\(\s*(\{\s*\})?\s*\)",
        // Entity Framework: a whole DbSet into memory
        r"\b(_?context|_?ctx|_?db|_?dbContext)\.\w+\.(ToList|ToListAsync|ToArray|ToArrayAsync)\(\)",
    ]
    .iter()
    .filter_map(|p| Regex::new(p).ok())
    .collect()
});

static SQL_ALL: LazyLock<Option<Regex>> = LazyLock::new(|| {
    // `SELECT * FROM orders`, or JPQL's `SELECT o FROM OrderImpl o`, with
    // nothing after the table (or its alias) but the end of the string.
    Regex::new(
        r#"(?i)["'`]\s*select\s+[\w*,\s.]+?\s+from\s+\w+(?:\s+(?:as\s+)?[a-z_]\w*)?\s*;?\s*["'`]"#,
    )
    .ok()
});

/// Queries on changed lines that load a whole table: no filter, no limit,
/// no page. Fine for a lookup table, slow once the table grows.
pub fn unbounded_queries(files: &[FileVersions], changed: &ChangedLines) -> Vec<UnboundedQuery> {
    let mut out = Vec::new();
    for f in files {
        let (Some(head), Some(touched)) = (&f.head, changed.files.get(&f.path)) else {
            continue;
        };
        if !is_source(&f.path)
            || is_test_path(&f.path)
            || crate::blindspots::batch_or_dev_path(&f.path)
        {
            continue;
        }
        let hash = matches!(ext(&f.path), "py" | "rb");
        for (i, raw) in head.lines().enumerate() {
            let n = i as u32 + 1;
            if !touched.contains(&n) {
                continue;
            }
            let code = code_only(raw, hash);
            let hit = UNBOUNDED.iter().any(|r| r.is_match(&code))
                || SQL_ALL.as_ref().is_some_and(|r| r.is_match(raw));
            if hit {
                out.push(UnboundedQuery {
                    file: f.path.clone(),
                    line: n,
                    evidence: raw.trim().chars().take(160).collect(),
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changed_all(path: &str, src: &str) -> ChangedLines {
        ChangedLines {
            files: [(path.to_owned(), (1..=src.lines().count() as u32).collect())].into(),
            ..Default::default()
        }
    }

    const OWNER: &str = "@Entity\npublic class Owner {\n  @Id\n  private Integer id;\n\n  @OneToMany(cascade = CascadeType.ALL, mappedBy = \"owner\")\n  private Set<Pet> pets = new HashSet<>();\n\n  @ManyToOne(fetch = FetchType.LAZY)\n  @JoinColumn(name = \"city_id\")\n  private City city;\n\n  @ManyToOne\n  private Clinic clinic;\n\n  @OneToMany(mappedBy = \"owner\")\n  @BatchSize(size = 50)\n  private List<Visit> visits;\n}\n";

    #[test]
    fn jpa_mapping_says_which_associations_are_lazy() {
        let lazy: Vec<String> = jpa_lazy("Owner.java", OWNER)
            .into_iter()
            .map(|l| l.field)
            .collect();
        assert_eq!(
            lazy,
            ["pets", "city"],
            "eager clinic and batched visits are fine"
        );
        let kt = "@Entity\nclass Owner(\n  @OneToMany(mappedBy = \"owner\") val pets: MutableSet<Pet> = mutableSetOf(),\n  @ManyToOne(fetch = FetchType.EAGER) val clinic: Clinic? = null,\n)\n";
        let lazy: Vec<String> = jpa_lazy("Owner.kt", kt)
            .into_iter()
            .map(|l| l.field)
            .collect();
        assert_eq!(lazy, ["pets"]);
    }

    fn service(body: &str) -> (FileVersions, ChangedLines) {
        let src = format!("class OwnerService {{\n  List<String> names(List<Owner> owners) {{\n{body}\n  }}\n}}\n");
        let path = "src/main/java/a/OwnerService.java";
        (
            FileVersions {
                path: path.into(),
                base: None,
                head: Some(src.clone()),
            },
            changed_all(path, &src),
        )
    }

    #[test]
    fn a_lazy_collection_read_per_owner_is_found() {
        let sources = vec![("src/main/java/a/Owner.java".to_owned(), OWNER.to_owned())];
        let (f, changed) = service(
            "    List<String> out = new ArrayList<>();\n    for (Owner o : owners) {\n      out.add(o.getName() + o.getPets().size());\n    }\n    return out;",
        );
        let found = lazy_associations(std::slice::from_ref(&f), &changed, &sources);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].evidence.contains("Owner.pets loads lazily"));
        // The eager association and the batched one are not reported.
        let (f, changed) = service(
            "    for (Owner o : owners) {\n      log(o.getClinic());\n      log(o.getVisits());\n    }\n    return null;",
        );
        assert!(lazy_associations(std::slice::from_ref(&f), &changed, &sources).is_empty());
    }

    #[test]
    fn a_fetch_join_or_entity_graph_before_the_loop_clears_it() {
        let repo = "interface OwnerRepository extends JpaRepository<Owner, Integer> {\n  @EntityGraph(attributePaths = \"pets\")\n  List<Owner> findWithPetsByLastName(String name);\n}\n";
        let sources = vec![
            ("src/main/java/a/Owner.java".to_owned(), OWNER.to_owned()),
            (
                "src/main/java/a/OwnerRepository.java".to_owned(),
                repo.to_owned(),
            ),
        ];
        let (f, changed) = service(
            "    List<Owner> owners2 = repo.findWithPetsByLastName(\"x\");\n    for (Owner o : owners2) {\n      log(o.getPets());\n    }\n    return null;",
        );
        assert!(lazy_associations(std::slice::from_ref(&f), &changed, &sources).is_empty());
        let (f, changed) = service(
            "    List<Owner> owners2 = em.createQuery(\"select o from Owner o join fetch o.pets\").getResultList();\n    for (Owner o : owners2) {\n      log(o.getPets());\n    }\n    return null;",
        );
        assert!(lazy_associations(std::slice::from_ref(&f), &changed, &sources).is_empty());
    }

    #[test]
    fn entity_framework_and_eloquent_lazy_loads_are_found() {
        let ctx = "class ShopContext : DbContext {\n  public DbSet<Order> Orders { get; set; }\n  public DbSet<Customer> Customers { get; set; }\n  protected override void OnConfiguring(DbContextOptionsBuilder b) => b.UseLazyLoadingProxies();\n}\n";
        let order = "public class Order {\n  public int Id { get; set; }\n  public virtual Customer Customer { get; set; }\n}\n";
        let code = "class Report {\n  void Run(List<Order> orders) {\n    foreach (var o in orders) {\n      Console.WriteLine(o.Customer.Name);\n    }\n  }\n}\n";
        let sources = vec![
            ("Data/ShopContext.cs".to_owned(), ctx.to_owned()),
            ("Models/Order.cs".to_owned(), order.to_owned()),
        ];
        let f = FileVersions {
            path: "Services/Report.cs".into(),
            base: None,
            head: Some(code.into()),
        };
        let found = lazy_associations(
            std::slice::from_ref(&f),
            &changed_all(&f.path, code),
            &sources,
        );
        assert_eq!(found.len(), 1, "{found:?}");

        let model = "class Post extends Model {\n  public function comments()\n  {\n    return $this->hasMany(Comment::class);\n  }\n}\n";
        let code = "<?php\nforeach (Post::where('published', true)->get() as $post) {\n  echo count($post->comments);\n}\n";
        let sources = vec![("app/Models/Post.php".to_owned(), model.to_owned())];
        let f = FileVersions {
            path: "app/Http/Controllers/PostController.php".into(),
            base: None,
            head: Some(code.into()),
        };
        let found = lazy_associations(
            std::slice::from_ref(&f),
            &changed_all(&f.path, code),
            &sources,
        );
        assert_eq!(found.len(), 1, "{found:?}");
        let eager = "<?php\nforeach (Post::with('comments')->get() as $post) {\n  echo count($post->comments);\n}\n";
        let f = FileVersions {
            head: Some(eager.into()),
            ..f
        };
        assert!(lazy_associations(
            std::slice::from_ref(&f),
            &changed_all(&f.path, eager),
            &sources
        )
        .is_empty());
    }

    #[test]
    fn getter_and_orm_xml_mappings_are_read() {
        let getters = "@Entity\n@Access(AccessType.PROPERTY)\npublic class Owner {\n  @OneToMany(mappedBy = \"owner\")\n  public Set<Pet> getPets() {\n    return pets;\n  }\n}\n";
        let lazy: Vec<String> = jpa_lazy("Owner.java", getters)
            .into_iter()
            .map(|l| l.field)
            .collect();
        assert_eq!(lazy, ["pets"]);
        let xml = "<entity-mappings>\n  <entity class=\"com.acme.Owner\">\n    <attributes>\n      <one-to-many name=\"pets\" mapped-by=\"owner\"/>\n      <many-to-one name=\"clinic\"/>\n      <one-to-many name=\"visits\" fetch=\"EAGER\"/>\n    </attributes>\n  </entity>\n</entity-mappings>\n";
        let all = orm_xml_associations(xml);
        let lazy: Vec<&str> = all
            .iter()
            .filter(|a| a.lazy)
            .map(|a| a.field.as_str())
            .collect();
        assert_eq!(lazy, ["pets"]);
        assert!(all
            .iter()
            .any(|a| a.field == "clinic" && a.to_one && !a.lazy));
    }

    #[test]
    fn a_list_query_on_an_entity_with_eager_references_is_found() {
        let sources = vec![
            ("src/main/java/a/Owner.java".to_owned(), OWNER.to_owned()),
            (
                "src/main/java/a/OwnerRepository.java".to_owned(),
                "public interface OwnerRepository extends JpaRepository<Owner, Integer> {\n  List<Owner> findByLastName(String name);\n  List<PetType> findPetTypes();\n  Owner findByEmail(String email);\n  @EntityGraph(attributePaths = \"clinic\")\n  List<Owner> findByCity(String city);\n}\n".to_owned(),
            ),
        ];
        let src = "class OwnerService {\n  private final OwnerRepository owners;\n  List<Owner> all() {\n    return owners.findAll();\n  }\n  List<Owner> named(String n) {\n    return owners.findByLastName(n);\n  }\n  Owner one(String e) {\n    owners.findPetTypes();\n    return owners.findByEmail(e);\n  }\n  List<Owner> city(String c) {\n    return owners.findByCity(c);\n  }\n}\n";
        let path = "src/main/java/a/OwnerService.java";
        let f = FileVersions {
            path: path.into(),
            base: None,
            head: Some(src.into()),
        };
        let found = eager_list_loads(std::slice::from_ref(&f), &changed_all(path, src), &sources);
        let lines: Vec<u32> = found.iter().map(|q| q.line).collect();
        assert_eq!(
            lines,
            [4, 7],
            "single results and entity graphs are fine: {found:?}"
        );
        assert!(found[0].evidence.contains("Owner.clinic is EAGER"));
    }

    #[test]
    fn sqlalchemy_lazy_relationships_read_in_a_loop_are_found() {
        let models = "class Base(DeclarativeBase):\n    pass\n\nclass Order(Base):\n    __tablename__ = \"orders\"\n    items: Mapped[list[\"Item\"]] = relationship(\n        back_populates=\"order\"\n    )\n    customer = relationship(\"Customer\", lazy=\"joined\")\n";
        let lazy: Vec<String> = sqlalchemy_lazy(models)
            .into_iter()
            .map(|l| l.field)
            .collect();
        assert_eq!(lazy, ["items"]);
        let sources = vec![("shop/models.py".to_owned(), models.to_owned())];
        let code = "def counts(session):\n    out = {}\n    for order in session.scalars(select(Order)):\n        out[order.id] = len(order.items)\n    return out\n";
        let f = FileVersions {
            path: "shop/report.py".into(),
            base: None,
            head: Some(code.into()),
        };
        let found = lazy_associations(
            std::slice::from_ref(&f),
            &changed_all(&f.path, code),
            &sources,
        );
        assert_eq!(found.len(), 1, "{found:?}");
        let eager = code.replace(
            "select(Order)",
            "select(Order).options(selectinload(Order.items))",
        );
        let f = FileVersions {
            head: Some(eager.clone()),
            ..f
        };
        assert!(lazy_associations(
            std::slice::from_ref(&f),
            &changed_all(&f.path, &eager),
            &sources
        )
        .is_empty());
    }

    #[test]
    fn whole_table_loads_are_found_and_paged_ones_are_not() {
        let cases = [
            (
                "src/main/java/a/S.java",
                "var all = ownerRepository.findAll();",
                true,
            ),
            (
                "src/main/java/a/S.java",
                "var page = ownerRepository.findAll(PageRequest.of(0, 20));",
                false,
            ),
            ("shop/views.py", "rows = list(Order.objects.all())", true),
            ("shop/views.py", "qs = Order.objects.all()", false),
            ("app/x.rb", "User.all.each { |u| notify(u) }", true),
            ("app/x.rb", "User.find_each { |u| notify(u) }", false),
            (
                "src/a.ts",
                "const all = await prisma.order.findMany();",
                true,
            ),
            (
                "src/a.ts",
                "const some = await prisma.order.findMany({ take: 20 });",
                false,
            ),
            (
                "src/db.go",
                "rows, err := db.Query(\"SELECT * FROM orders\")",
                true,
            ),
            (
                "src/db.go",
                "rows, err := db.Query(\"SELECT * FROM orders WHERE id = $1\", id)",
                false,
            ),
        ];
        for (path, line, expect) in cases {
            let f = FileVersions {
                path: path.into(),
                base: None,
                head: Some(format!("{line}\n")),
            };
            let found = unbounded_queries(std::slice::from_ref(&f), &changed_all(path, line));
            assert_eq!(!found.is_empty(), expect, "{line}");
        }
    }
}
