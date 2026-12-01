//! Public interface of an existing repository: exported functions, classes,
//! types and their signatures. Used so interface contracts match the
//! codebase's naming and style. Repository content is untrusted; this module
//! only reads syntax and never executes anything.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tree_sitter::Node;

use crate::syntax::{language_for_path, parse, SourceLanguage};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SymbolKind {
    Function,
    Method,
    Class,
    Struct,
    Enum,
    Trait,
    Interface,
    TypeAlias,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Symbol {
    pub language: SourceLanguage,
    /// Path relative to the repository root.
    pub file: PathBuf,
    pub line: usize,
    pub kind: SymbolKind,
    /// `Class.method` for methods.
    pub name: String,
    /// The declaration without its body, whitespace-collapsed.
    pub signature: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterfaceSummary {
    pub symbols: Vec<Symbol>,
    /// True when limits cut the scan short.
    pub truncated: bool,
}

impl InterfaceSummary {
    /// Compact text for prompts, at most `max_chars`.
    pub fn render(&self, max_chars: usize) -> String {
        let mut out = String::new();
        for s in &self.symbols {
            let line = format!("{}:{} {}\n", s.file.display(), s.line, s.signature);
            if out.len() + line.len() > max_chars {
                out.push_str("[... more symbols omitted ...]\n");
                break;
            }
            out.push_str(&line);
        }
        out
    }
}

const MAX_FILES: usize = 2000;
const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_SIGNATURE: usize = 300;

fn is_test_path(rel: &Path) -> bool {
    let s = rel.to_string_lossy().replace('\\', "/");
    s.split('/').any(|c| {
        matches!(
            c,
            "tests"
                | "test"
                | "__tests__"
                | "spec"
                | "fixtures"
                | "node_modules"
                | "target"
                | "dist"
                | "build"
        )
    }) || rel.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
        n.starts_with("test_")
            || n.ends_with("_test.py")
            || n.contains(".test.")
            || n.contains(".spec.")
    })
}

/// Scans `repo` (respecting .gitignore) for public symbols.
pub fn public_interface(repo: &Path) -> InterfaceSummary {
    let mut summary = InterfaceSummary::default();
    let mut files = 0;
    let walker = ignore::WalkBuilder::new(repo)
        .hidden(true)
        .git_ignore(true)
        .follow_links(false)
        .build();
    for entry in walker.flatten() {
        let path = entry.path();
        let Some(language) = language_for_path(path) else {
            continue;
        };
        let Ok(rel) = path.strip_prefix(repo) else {
            continue;
        };
        if is_test_path(rel)
            || entry
                .metadata()
                .map(|m| m.len() > MAX_FILE_BYTES)
                .unwrap_or(true)
        {
            continue;
        }
        files += 1;
        if files > MAX_FILES {
            summary.truncated = true;
            break;
        }
        let Ok(source) = std::fs::read_to_string(path) else {
            continue;
        };
        summary.symbols.extend(symbols_in(language, rel, &source));
    }
    summary
        .symbols
        .sort_by(|a, b| a.file.cmp(&b.file).then(a.line.cmp(&b.line)));
    summary
}

pub fn symbols_in(language: SourceLanguage, rel: &Path, source: &str) -> Vec<Symbol> {
    let Ok(tree) = parse(language, source) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let ctx = Ctx {
        language,
        rel,
        src: source.as_bytes(),
    };
    match language {
        SourceLanguage::Python => python(&ctx, tree.root_node(), None, &mut out),
        SourceLanguage::TypeScript | SourceLanguage::Tsx | SourceLanguage::JavaScript => {
            typescript(&ctx, tree.root_node(), &mut out)
        }
        SourceLanguage::Rust => rust(&ctx, tree.root_node(), None, &mut out),
    }
    out
}

struct Ctx<'a> {
    language: SourceLanguage,
    rel: &'a Path,
    src: &'a [u8],
}

impl Ctx<'_> {
    fn text(&self, n: Node) -> String {
        n.utf8_text(self.src).unwrap_or("").to_owned()
    }

    /// Declaration text up to (not including) the body node.
    fn signature(&self, n: Node, body_field: &str) -> String {
        let end = n
            .child_by_field_name(body_field)
            .map_or(n.end_byte(), |b| b.start_byte());
        let raw = String::from_utf8_lossy(&self.src[n.start_byte()..end]);
        let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        let trimmed = collapsed.trim_end_matches([':', '{', ' ']).to_owned();
        trimmed.chars().take(MAX_SIGNATURE).collect()
    }

    fn push(
        &self,
        out: &mut Vec<Symbol>,
        n: Node,
        kind: SymbolKind,
        name: String,
        signature: String,
    ) {
        out.push(Symbol {
            language: self.language,
            file: self.rel.to_path_buf(),
            line: n.start_position().row + 1,
            kind,
            name,
            signature,
        });
    }
}

fn python(ctx: &Ctx, node: Node, class: Option<&str>, out: &mut Vec<Symbol>) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        // Decorators wrap the definition they apply to.
        let def = if child.kind() == "decorated_definition" {
            child.child_by_field_name("definition").unwrap_or(child)
        } else {
            child
        };
        let Some(name) = def.child_by_field_name("name").map(|n| ctx.text(n)) else {
            continue;
        };
        if name.starts_with('_') && name != "__init__" {
            continue;
        }
        match def.kind() {
            "function_definition" => {
                let (kind, full) = match class {
                    Some(c) => (SymbolKind::Method, format!("{c}.{name}")),
                    None => (SymbolKind::Function, name.clone()),
                };
                ctx.push(out, def, kind, full, ctx.signature(def, "body"));
            }
            "class_definition" if class.is_none() => {
                ctx.push(
                    out,
                    def,
                    SymbolKind::Class,
                    name.clone(),
                    ctx.signature(def, "body"),
                );
                if let Some(body) = def.child_by_field_name("body") {
                    python(ctx, body, Some(&name), out);
                }
            }
            _ => {}
        }
    }
}

fn typescript(ctx: &Ctx, root: Node, out: &mut Vec<Symbol>) {
    let mut cursor = root.walk();
    for stmt in root.named_children(&mut cursor) {
        if stmt.kind() != "export_statement" {
            continue;
        }
        let Some(decl) = stmt.child_by_field_name("declaration") else {
            continue;
        };
        let name = decl.child_by_field_name("name").map(|n| ctx.text(n));
        match (decl.kind(), name) {
            ("function_declaration" | "generator_function_declaration", Some(name)) => {
                ctx.push(
                    out,
                    decl,
                    SymbolKind::Function,
                    name,
                    ctx.signature(decl, "body"),
                );
            }
            ("class_declaration" | "abstract_class_declaration", Some(name)) => {
                ctx.push(
                    out,
                    decl,
                    SymbolKind::Class,
                    name.clone(),
                    ctx.signature(decl, "body"),
                );
                if let Some(body) = decl.child_by_field_name("body") {
                    let mut c = body.walk();
                    for member in body.named_children(&mut c) {
                        if member.kind() != "method_definition" {
                            continue;
                        }
                        let private = ctx.text(member).starts_with("private")
                            || ctx.text(member).starts_with('#');
                        if let (Some(m), false) = (
                            member.child_by_field_name("name").map(|n| ctx.text(n)),
                            private,
                        ) {
                            ctx.push(
                                out,
                                member,
                                SymbolKind::Method,
                                format!("{name}.{m}"),
                                ctx.signature(member, "body"),
                            );
                        }
                    }
                }
            }
            ("interface_declaration", Some(name)) => {
                ctx.push(
                    out,
                    decl,
                    SymbolKind::Interface,
                    name,
                    ctx.signature(decl, "body"),
                );
            }
            ("type_alias_declaration", Some(name)) => {
                ctx.push(
                    out,
                    decl,
                    SymbolKind::TypeAlias,
                    name,
                    ctx.signature(decl, "__none__"),
                );
            }
            ("enum_declaration", Some(name)) => {
                ctx.push(
                    out,
                    decl,
                    SymbolKind::Enum,
                    name,
                    ctx.signature(decl, "body"),
                );
            }
            ("lexical_declaration", _) => {
                // export const handler = (req: Request): Response => { ... }
                let mut c = decl.walk();
                for d in decl.named_children(&mut c) {
                    let value = d.child_by_field_name("value");
                    let is_fn = value.is_some_and(|v| {
                        matches!(
                            v.kind(),
                            "arrow_function" | "function_expression" | "function"
                        )
                    });
                    if let (Some(n), true, Some(v)) = (d.child_by_field_name("name"), is_fn, value)
                    {
                        let sig = format!("const {} = {}", ctx.text(n), ctx.signature(v, "body"));
                        ctx.push(
                            out,
                            d,
                            SymbolKind::Function,
                            ctx.text(n),
                            sig.chars().take(MAX_SIGNATURE).collect(),
                        );
                    }
                }
            }
            _ => {}
        }
    }
}

fn is_pub(ctx: &Ctx, n: Node) -> bool {
    let mut c = n.walk();
    let public = n
        .named_children(&mut c)
        .any(|ch| ch.kind() == "visibility_modifier" && ctx.text(ch) == "pub");
    public
}

fn rust(ctx: &Ctx, node: Node, owner: Option<&str>, out: &mut Vec<Symbol>) {
    let mut cursor = node.walk();
    for item in node.named_children(&mut cursor) {
        let name = item.child_by_field_name("name").map(|n| ctx.text(n));
        match (item.kind(), name) {
            ("function_item", Some(name)) if is_pub(ctx, item) => {
                let (kind, full) = match owner {
                    Some(o) => (SymbolKind::Method, format!("{o}::{name}")),
                    None => (SymbolKind::Function, name),
                };
                ctx.push(out, item, kind, full, ctx.signature(item, "body"));
            }
            ("struct_item", Some(name)) if is_pub(ctx, item) => {
                ctx.push(
                    out,
                    item,
                    SymbolKind::Struct,
                    name,
                    ctx.signature(item, "body"),
                );
            }
            ("enum_item", Some(name)) if is_pub(ctx, item) => {
                ctx.push(
                    out,
                    item,
                    SymbolKind::Enum,
                    name,
                    ctx.signature(item, "body"),
                );
            }
            ("trait_item", Some(name)) if is_pub(ctx, item) => {
                ctx.push(
                    out,
                    item,
                    SymbolKind::Trait,
                    name,
                    ctx.signature(item, "body"),
                );
            }
            ("type_item", Some(name)) if is_pub(ctx, item) => {
                ctx.push(
                    out,
                    item,
                    SymbolKind::TypeAlias,
                    name,
                    ctx.signature(item, "__none__"),
                );
            }
            ("impl_item", _) => {
                let ty = item
                    .child_by_field_name("type")
                    .map(|t| ctx.text(t))
                    .unwrap_or_default();
                if let Some(body) = item.child_by_field_name("body") {
                    rust(ctx, body, Some(&ty), out);
                }
            }
            ("mod_item", _) if is_pub(ctx, item) => {
                if let Some(body) = item.child_by_field_name("body") {
                    rust(ctx, body, owner, out);
                }
            }
            _ => {}
        }
    }
}

/// Every function, method and class definition (any visibility) with its
/// line span, for finding the code around changed lines.
pub fn definitions(language: SourceLanguage, source: &str) -> Vec<(String, u32, u32)> {
    let Ok(tree) = parse(language, source) else {
        return Vec::new();
    };
    let kinds: &[&str] = match language {
        SourceLanguage::Python => &["function_definition", "class_definition"],
        SourceLanguage::Rust => &[
            "function_item",
            "impl_item",
            "struct_item",
            "enum_item",
            "trait_item",
        ],
        _ => &[
            "function_declaration",
            "method_definition",
            "class_declaration",
            "arrow_function",
            "function_expression",
        ],
    };
    let mut out = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(n) = stack.pop() {
        if kinds.contains(&n.kind()) {
            let name = n
                .child_by_field_name("name")
                .or_else(|| n.child_by_field_name("type"))
                .or_else(|| n.parent().and_then(|p| p.child_by_field_name("name")))
                .and_then(|x| x.utf8_text(source.as_bytes()).ok())
                .unwrap_or("")
                .to_owned();
            if !name.is_empty() {
                out.push((
                    name,
                    n.start_position().row as u32 + 1,
                    n.end_position().row as u32 + 1,
                ));
            }
        }
        let mut c = n.walk();
        stack.extend(n.children(&mut c));
    }
    out.sort_by_key(|(_, s, _)| *s);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(lang: SourceLanguage, src: &str) -> Vec<(SymbolKind, String, String)> {
        symbols_in(lang, Path::new("m"), src)
            .into_iter()
            .map(|s| (s.kind, s.name, s.signature))
            .collect()
    }

    #[test]
    fn python_public_functions_classes_and_methods() {
        let src = "import x\n\ndef create_order(customer_id: int, items: list[Item]) -> Order:\n    pass\n\ndef _helper():\n    pass\n\n@dataclass\nclass Order:\n    def total(self) -> Decimal:\n        return 0\n    def _secret(self):\n        pass\n";
        assert_eq!(
            names(SourceLanguage::Python, src),
            vec![
                (
                    SymbolKind::Function,
                    "create_order".into(),
                    "def create_order(customer_id: int, items: list[Item]) -> Order".into()
                ),
                (SymbolKind::Class, "Order".into(), "class Order".into()),
                (
                    SymbolKind::Method,
                    "Order.total".into(),
                    "def total(self) -> Decimal".into()
                ),
            ]
        );
    }

    #[test]
    fn typescript_exports_only() {
        let src = "function internal() {}\nexport function createOrder(customerId: string): Promise<Order> { return x; }\nexport interface Order { id: string }\nexport type Id = string;\nexport const handler = async (req: Request): Promise<Response> => { return r; };\nexport class Cart {\n  add(item: Item): void {}\n  private hidden() {}\n}\n";
        let got: Vec<String> = names(SourceLanguage::TypeScript, src)
            .into_iter()
            .map(|(_, n, _)| n)
            .collect();
        assert_eq!(
            got,
            vec!["createOrder", "Order", "Id", "handler", "Cart", "Cart.add"]
        );
        let sigs = names(SourceLanguage::TypeScript, src);
        assert_eq!(
            sigs[0].2,
            "function createOrder(customerId: string): Promise<Order>"
        );
    }

    #[test]
    fn rust_pub_items_and_methods() {
        let src = "pub fn parse(input: &str) -> Result<Doc, Error> { todo!() }\nfn private() {}\npub struct Doc { a: u8 }\nimpl Doc {\n    pub fn len(&self) -> usize { 0 }\n    fn inner(&self) {}\n}\npub trait Store { fn get(&self); }\n";
        let got: Vec<(SymbolKind, String)> = names(SourceLanguage::Rust, src)
            .into_iter()
            .map(|(k, n, _)| (k, n))
            .collect();
        assert_eq!(
            got,
            vec![
                (SymbolKind::Function, "parse".into()),
                (SymbolKind::Struct, "Doc".into()),
                (SymbolKind::Method, "Doc::len".into()),
                (SymbolKind::Trait, "Store".into()),
            ]
        );
    }

    #[test]
    fn repository_scan_skips_tests_and_ignored_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::create_dir_all(dir.path().join("tests")).unwrap();
        std::fs::write(
            dir.path().join("src/api.py"),
            "def get_user(user_id: int) -> User:\n    pass\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("tests/test_api.py"),
            "def test_get_user():\n    pass\n",
        )
        .unwrap();
        std::fs::write(dir.path().join(".gitignore"), "generated/\n").unwrap();
        std::fs::create_dir_all(dir.path().join("generated")).unwrap();
        std::fs::write(dir.path().join("generated/x.py"), "def gen():\n    pass\n").unwrap();
        // .gitignore is honoured only inside a git repository.
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        let s = public_interface(dir.path());
        let names: Vec<&str> = s.symbols.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["get_user"]);
        assert!(s
            .render(1000)
            .contains("src/api.py:1 def get_user(user_id: int) -> User"));
    }
}
