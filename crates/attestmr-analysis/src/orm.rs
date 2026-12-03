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

/// JPA associations that load lazily: `@OneToMany` and `@ManyToMany`
/// unless eager, `@ManyToOne` and `@OneToOne` when marked lazy; not those
/// batched or subselected, which do not cost a query per row.
fn jpa_lazy(path: &str, src: &str) -> Vec<Lazy> {
    let kotlin = ext(path) == "kt";
    let field_re = if kotlin {
        KT_PROPERTY.as_ref()
    } else {
        JPA_FIELD.as_ref()
    };
    let (Some(field_re), Some(class_re)) = (field_re, JPA_CLASS.as_ref()) else {
        return Vec::new();
    };
    if !src.contains("@Entity") {
        return Vec::new();
    }
    let Some(entity) = class_re.captures(src).map(|c| c[1].to_owned()) else {
        return Vec::new();
    };
    let lines: Vec<&str> = src.lines().collect();
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        if t.is_empty() || (t.starts_with('@') && !kotlin) {
            continue;
        }
        let Some(name) = field_re
            .captures(line)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_owned())
        else {
            continue;
        };
        // The annotations right above the field.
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
        let to_many = block.contains("@OneToMany") || block.contains("@ManyToMany");
        let to_one = block.contains("@ManyToOne") || block.contains("@OneToOne");
        let lazy = (to_many && !block.contains("FetchType.EAGER"))
            || (to_one && block.contains("FetchType.LAZY"));
        let batched = block.contains("@BatchSize") || block.contains("SUBSELECT");
        if lazy && !batched && !path.is_empty() {
            out.push(Lazy {
                entity: entity.clone(),
                field: name,
                framework: "jpa",
            });
        }
    }
    out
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
    let mut lazy: Vec<Lazy> = Vec::new();
    for (path, src) in head_sources {
        match ext(path) {
            "java" | "kt" => lazy.extend(jpa_lazy(path, src)),
            "php" => lazy.extend(eloquent_lazy(path, src)),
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
            _ => (&["php"], format!(r"->{}\b", regex::escape(&l.field))),
        };
        let Ok(re) = Regex::new(&pattern) else {
            continue;
        };
        for lang in langs {
            by_lang.entry(lang).or_default().push((l, re.clone()));
        }
    }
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
        // Only associations of entities this file uses.
        let candidates: Vec<&(&Lazy, Regex)> = candidates
            .iter()
            .filter(|(l, _)| {
                l.entity.is_empty()
                    || Regex::new(&format!(r"\b{}\b", regex::escape(&l.entity)))
                        .is_ok_and(|r| r.is_match(head))
            })
            .collect();
        if candidates.is_empty() {
            continue;
        }
        let lines: Vec<&str> = head.lines().collect();
        let mut seen = BTreeSet::new();
        for (loop_line, start, end) in loop_bodies(&f.path, head) {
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
                let code = code_only(raw, false);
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
                            l.entity,
                            l.field
                        ),
                    });
                }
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
    Regex::new(r#"(?i)["'`]\s*select\s+[\w*,\s.]+?\s+from\s+\w+\s*;?\s*["'`]"#).ok()
});

/// Queries on changed lines that load a whole table: no filter, no limit,
/// no page. Fine for a lookup table, slow once the table grows.
pub fn unbounded_queries(files: &[FileVersions], changed: &ChangedLines) -> Vec<UnboundedQuery> {
    let mut out = Vec::new();
    for f in files {
        let (Some(head), Some(touched)) = (&f.head, changed.files.get(&f.path)) else {
            continue;
        };
        if !is_source(&f.path) || is_test_path(&f.path) {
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
