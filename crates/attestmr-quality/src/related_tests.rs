//! The tests related to a change, as a narrowed test command. Mutation
//! testing runs the tests once per mutant; on a large suite only the tests
//! that touch the changed code can finish, and they are the ones expected to
//! catch a mutant anyway.

use std::collections::BTreeSet;
use std::path::Path;

/// Test files under `root` whose text names one of `names`.
fn tests_naming(
    root: &Path,
    names: &BTreeSet<String>,
    is_test: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    let mut out = Vec::new();
    for e in ignore::WalkBuilder::new(root)
        .hidden(true)
        .build()
        .flatten()
    {
        if !e.file_type().is_some_and(|t| t.is_file()) || out.len() >= 200 {
            continue;
        }
        let Ok(rel) = e.path().strip_prefix(root) else {
            continue;
        };
        let rel = rel.to_string_lossy().replace('\\', "/");
        if rel.starts_with(".pg-") || !is_test(&rel) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(e.path()) else {
            continue;
        };
        if names.iter().any(|n| text.contains(n.as_str())) {
            out.push(rel);
        }
    }
    out.sort();
    out
}

/// Test modules that import one of the changed Python modules: by its
/// dotted path or its last two parts (`order.utils`), or, inside the same
/// package, relatively (`from ..utils import`). A bare `utils` would match
/// half a large project. Fixture modules and conftest.py are not test files.
fn pytest_files(root: &Path, sources: &[&String]) -> Vec<String> {
    struct Module {
        patterns: Vec<regex::Regex>,
        package: String,
        relative: String,
    }
    let modules: Vec<Module> = sources
        .iter()
        .filter(|f| f.ends_with(".py"))
        .filter_map(|f| {
            let path = f.trim_end_matches(".py").trim_end_matches("/__init__");
            let dotted = path.trim_start_matches("src/").replace('/', ".");
            let parts: Vec<&str> = dotted.split('.').collect();
            let last = *parts.last()?;
            let mut keys = vec![dotted.clone()];
            if parts.len() >= 2 {
                keys.push(parts[parts.len() - 2..].join("."));
            }
            // The full path must not continue a longer one; the last two parts
            // may follow dots (`from ....order.utils import`).
            let mut patterns: Vec<regex::Regex> = Vec::new();
            for (i, k) in keys.iter().enumerate() {
                let before = if i == 0 { r"[^\w.]" } else { r"[^\w]" };
                if let Ok(r) = regex::Regex::new(&format!(r"(^|{before}){}\b", regex::escape(k))) {
                    patterns.push(r);
                }
            }
            let package = path
                .rsplit_once('/')
                .map_or(String::new(), |(d, _)| format!("{d}/"));
            Some(Module {
                patterns,
                package,
                relative: format!(".{last} import"),
            })
        })
        .collect();
    let mut out = Vec::new();
    for e in ignore::WalkBuilder::new(root)
        .hidden(true)
        .build()
        .flatten()
    {
        if !e.file_type().is_some_and(|t| t.is_file()) || out.len() >= 200 {
            continue;
        }
        let Ok(rel) = e.path().strip_prefix(root) else {
            continue;
        };
        let rel = rel.to_string_lossy().replace('\\', "/");
        let name = rel.rsplit('/').next().unwrap_or(&rel);
        let test_module =
            name.ends_with(".py") && (name.starts_with("test_") || name.ends_with("_test.py"));
        if rel.starts_with(".pg-") || !test_module {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(e.path()) else {
            continue;
        };
        let imports = modules.iter().any(|m| {
            m.patterns.iter().any(|p| p.is_match(&text))
                || (rel.starts_with(&m.package) && text.contains(&m.relative))
        });
        if imports {
            out.push(rel);
        }
    }
    out.sort();
    out
}

/// A lint command that checks the whole tree (`ruff check .`, `eslint .`,
/// `flake8`, `rubocop`) narrowed to the changed files it understands, so
/// problems the code base already had do not fail every merge request.
/// `None` when the linter is not recognised or no changed file is its kind.
pub fn narrow_lint(command: &str, changed: &[String]) -> Option<String> {
    let cmd = command.trim();
    let words: Vec<&str> = cmd.split_whitespace().collect();
    let has = |tool: &str| words.iter().any(|w| w.ends_with(tool));
    let exts: &[&str] = if has("ruff") || has("flake8") || has("pylint") || has("black") {
        &[".py"]
    } else if has("eslint") || has("biome") {
        &[".js", ".jsx", ".mjs", ".cjs", ".ts", ".tsx", ".mts", ".cts"]
    } else if has("rubocop") {
        &[".rb"]
    } else {
        return None;
    };
    let files: Vec<String> = changed
        .iter()
        .filter(|f| exts.iter().any(|e| f.ends_with(e)))
        .map(|f| q(f))
        .collect();
    if files.is_empty() {
        return None;
    }
    // `ruff check .` or `eslint src` loses its path; a bare `flake8` gains one.
    let tool_at = words
        .iter()
        .position(|w| {
            [
                "ruff", "flake8", "pylint", "black", "eslint", "biome", "rubocop",
            ]
            .iter()
            .any(|t| w.ends_with(t))
        })
        .unwrap_or(0);
    let last = words.len() - 1;
    let is_path = last > tool_at
        && !words[last].starts_with('-')
        && !matches!(words[last], "check" | "format" | "lint");
    let base: Vec<&str> = if is_path {
        words[..last].to_vec()
    } else {
        words
    };
    Some(format!("{} {}", base.join(" "), files.join(" ")))
}

fn stem(f: &str) -> String {
    Path::new(f)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn q(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// `command` narrowed to the tests related to `changed` (source files,
/// relative to `root`), or `None` when the runner is not recognised or no
/// related test is found; the caller then runs the whole suite.
pub fn narrow(
    command: &str,
    root: &Path,
    changed: &[String],
    is_test: &dyn Fn(&str) -> bool,
) -> Option<String> {
    let cmd = command.trim();
    let sources: Vec<&String> = changed.iter().filter(|f| !is_test(f)).collect();
    if sources.is_empty() {
        return None;
    }
    let words: Vec<&str> = cmd.split_whitespace().collect();
    let runs = |tool: &str| words.iter().any(|w| w.ends_with(tool));
    if runs("mvn") || runs("mvnw") || runs("gradle") || runs("gradlew") {
        let names: BTreeSet<String> = sources
            .iter()
            .map(|f| stem(f))
            .filter(|s| !s.is_empty())
            .collect();
        let classes: BTreeSet<String> = tests_naming(root, &names, is_test)
            .iter()
            .filter(|f| f.ends_with(".java") || f.ends_with(".kt"))
            .map(|f| stem(f))
            .collect();
        if classes.is_empty() {
            return None;
        }
        return Some(if runs("gradle") || runs("gradlew") {
            let filters: Vec<String> = classes
                .iter()
                .map(|c| format!("--tests {}", q(&format!("*{c}"))))
                .collect();
            format!("{cmd} {}", filters.join(" "))
        } else {
            let list = classes.into_iter().collect::<Vec<_>>().join(",");
            format!(
                "{cmd} -Dtest={} -Dsurefire.failIfNoSpecifiedTests=false",
                q(&list)
            )
        });
    }
    if words.windows(2).any(|w| w[0] == "go" && w[1] == "test") {
        let pkgs: BTreeSet<String> = sources
            .iter()
            .filter(|f| f.ends_with(".go"))
            .map(|f| match f.rsplit_once('/') {
                Some((d, _)) => format!("./{d}/"),
                None => "./".to_owned(),
            })
            .collect();
        if pkgs.is_empty() {
            return None;
        }
        let pkgs: Vec<String> = pkgs.iter().map(|p| q(p)).collect();
        // `go test ./...` becomes `go test ./orders/ ./billing/`.
        let base: String = words
            .iter()
            .filter(|w| !w.starts_with("./"))
            .copied()
            .collect::<Vec<_>>()
            .join(" ");
        return Some(format!("{base} {}", pkgs.join(" ")));
    }
    if runs("pytest") {
        let files = pytest_files(root, &sources);
        let files: Vec<String> = files.iter().map(|f| q(f)).collect();
        if files.is_empty() {
            return None;
        }
        return Some(format!("{cmd} {}", files.join(" ")));
    }
    let js: Vec<String> = sources
        .iter()
        .filter(|f| {
            [".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs"]
                .iter()
                .any(|e| f.ends_with(e))
        })
        .map(|f| q(f))
        .collect();
    if !js.is_empty() {
        if runs("jest") {
            return Some(format!("{cmd} --findRelatedTests {}", js.join(" ")));
        }
        if let Some(i) = words.iter().position(|w| w.ends_with("vitest")) {
            // `vitest run` becomes `vitest related --run <files>`.
            let mut out: Vec<String> = words[..=i].iter().map(|w| w.to_string()).collect();
            out.push("related".into());
            out.push("--run".into());
            out.extend(
                words[i + 1..]
                    .iter()
                    .filter(|w| **w != "run")
                    .map(|w| w.to_string()),
            );
            out.extend(js);
            return Some(out.join(" "));
        }
    }
    None
}

/// [`narrow`] for a command that may start with `cd '<folder>' && `, as a
/// monorepo component's commands do: the folder becomes the root and the
/// changed paths become relative to it.
pub fn narrow_command(
    command: &str,
    root: &Path,
    changed: &[String],
    is_test: &dyn Fn(&str) -> bool,
) -> Option<String> {
    if let Some(rest) = command.strip_prefix("cd '") {
        let (folder, tail) = rest.split_once("' && ")?;
        let inner: Vec<String> = changed
            .iter()
            .filter_map(|f| f.strip_prefix(&format!("{folder}/")).map(String::from))
            .collect();
        return narrow(tail, &root.join(folder), &inner, is_test)
            .map(|n| format!("cd {} && {n}", q(folder)));
    }
    narrow(command, root, changed, is_test)
}

/// `command` run on just `tests` (test files relative to the repository),
/// or `None` when the runner is not recognised. A command starting with
/// `cd '<folder>' && ` keeps only the tests in that folder.
pub fn only_tests(command: &str, tests: &[String]) -> Option<String> {
    if let Some(rest) = command.strip_prefix("cd '") {
        let (folder, tail) = rest.split_once("' && ")?;
        let inner: Vec<String> = tests
            .iter()
            .filter_map(|f| f.strip_prefix(&format!("{folder}/")).map(String::from))
            .collect();
        return only_tests(tail, &inner).map(|n| format!("cd {} && {n}", q(folder)));
    }
    if tests.is_empty() {
        return None;
    }
    let cmd = command.trim();
    let words: Vec<&str> = cmd.split_whitespace().collect();
    let runs = |tool: &str| words.iter().any(|w| w.ends_with(tool));
    let quoted = || tests.iter().map(|t| q(t)).collect::<Vec<_>>().join(" ");
    if runs("mvn") || runs("mvnw") || runs("gradle") || runs("gradlew") {
        let classes: BTreeSet<String> = tests
            .iter()
            .filter(|f| f.ends_with(".java") || f.ends_with(".kt"))
            .map(|f| stem(f))
            .collect();
        if classes.is_empty() {
            return None;
        }
        return Some(if runs("gradle") || runs("gradlew") {
            let filters: Vec<String> = classes
                .iter()
                .map(|c| format!("--tests {}", q(&format!("*{c}"))))
                .collect();
            format!("{cmd} {}", filters.join(" "))
        } else {
            let list = classes.into_iter().collect::<Vec<_>>().join(",");
            format!(
                "{cmd} -Dtest={} -Dsurefire.failIfNoSpecifiedTests=false",
                q(&list)
            )
        });
    }
    if words.windows(2).any(|w| w[0] == "go" && w[1] == "test") {
        let pkgs: BTreeSet<String> = tests
            .iter()
            .map(|f| match f.rsplit_once('/') {
                Some((d, _)) => q(&format!("./{d}/")),
                None => q("./"),
            })
            .collect();
        let base: String = words
            .iter()
            .filter(|w| !w.starts_with("./"))
            .copied()
            .collect::<Vec<_>>()
            .join(" ");
        return Some(format!(
            "{base} {}",
            pkgs.into_iter().collect::<Vec<_>>().join(" ")
        ));
    }
    if runs("pytest") || runs("jest") {
        return Some(format!("{cmd} {}", quoted()));
    }
    if let Some(i) = words.iter().position(|w| w.ends_with("vitest")) {
        let mut out: Vec<String> = words[..=i].iter().map(|w| w.to_string()).collect();
        out.push("run".into());
        out.extend(
            words[i + 1..]
                .iter()
                .filter(|w| **w != "run")
                .map(|w| w.to_string()),
        );
        out.push(quoted());
        return Some(out.join(" "));
    }
    None
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_command_runs_just_the_named_test_files() {
        let t = |c: &str, f: &[&str]| {
            only_tests(c, &f.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        };
        assert_eq!(
            t("python -m pytest -q", &["shop/tests/test_a.py"]).as_deref(),
            Some("python -m pytest -q 'shop/tests/test_a.py'")
        );
        assert_eq!(
            t("mvn -B -o test", &["src/test/java/a/OrderTest.java"]).as_deref(),
            Some("mvn -B -o test -Dtest='OrderTest' -Dsurefire.failIfNoSpecifiedTests=false")
        );
        assert_eq!(
            t("npx vitest run", &["src/a.test.ts"]).as_deref(),
            Some("npx vitest run 'src/a.test.ts'")
        );
        assert_eq!(
            t("go test ./...", &["orders/total_test.go"]).as_deref(),
            Some("go test './orders/'")
        );
        assert_eq!(
            t(
                "cd 'api' && python -m pytest",
                &["api/tests/test_x.py", "web/x.test.ts"]
            )
            .as_deref(),
            Some("cd 'api' && python -m pytest 'tests/test_x.py'")
        );
        assert_eq!(t("make test", &["a_test.py"]), None);
        assert_eq!(t("python -m pytest", &[]), None);
    }

    use super::*;

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for (p, t) in files {
            let path = d.path().join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, t).unwrap();
        }
        d
    }

    fn is_test(p: &str) -> bool {
        p.contains("/test/")
            || p.contains("test_")
            || p.contains("_test.")
            || p.contains(".test.")
            || p.starts_with("tests/")
    }

    #[test]
    fn lint_commands_check_the_changed_files() {
        let changed = vec!["shop/orders.py".to_owned(), "web/app.ts".to_owned()];
        assert_eq!(
            narrow_lint("python -m ruff check .", &changed).as_deref(),
            Some("python -m ruff check 'shop/orders.py'")
        );
        assert_eq!(
            narrow_lint("npx eslint src", &changed).as_deref(),
            Some("npx eslint 'web/app.ts'")
        );
        assert_eq!(
            narrow_lint("flake8", &changed).as_deref(),
            Some("flake8 'shop/orders.py'")
        );
        assert_eq!(narrow_lint("cargo clippy -- -D warnings", &changed), None);
        assert_eq!(narrow_lint("bundle exec rubocop", &changed), None);
    }

    #[test]
    fn maven_and_gradle_run_the_test_classes_that_name_the_change() {
        let d = tree(&[
            ("src/test/java/a/PricingTest.java", "new Pricing()"),
            ("src/test/java/a/CheckoutTest.java", "Pricing p;"),
            ("src/test/java/a/UnrelatedTest.java", "new Other()"),
        ]);
        let changed = vec!["src/main/java/a/Pricing.java".to_owned()];
        assert_eq!(
            narrow("mvn -B -o test", d.path(), &changed, &is_test).unwrap(),
            "mvn -B -o test -Dtest='CheckoutTest,PricingTest' -Dsurefire.failIfNoSpecifiedTests=false"
        );
        assert_eq!(
            narrow("./gradlew --offline test", d.path(), &changed, &is_test).unwrap(),
            "./gradlew --offline test --tests '*CheckoutTest' --tests '*PricingTest'"
        );
        assert!(
            narrow(
                "mvn -B -o test",
                d.path(),
                &["src/main/java/a/Lonely.java".into()],
                &is_test
            )
            .is_none(),
            "nothing names it: whole suite"
        );
    }

    #[test]
    fn go_pytest_jest_and_vitest() {
        let d = tree(&[
            ("tests/test_pricing.py", "from shop.pricing import total"),
            ("tests/test_other.py", "import x"),
        ]);
        assert_eq!(
            narrow(
                "go test ./...",
                d.path(),
                &["orders/total.go".into(), "billing/fee.go".into()],
                &is_test
            )
            .unwrap(),
            "go test './billing/' './orders/'"
        );
        assert_eq!(
            narrow(
                "python -m pytest -q",
                d.path(),
                &["src/shop/pricing.py".into()],
                &is_test
            )
            .unwrap(),
            "python -m pytest -q 'tests/test_pricing.py'"
        );
        assert_eq!(
            narrow("npx jest", d.path(), &["src/cart.ts".into()], &is_test).unwrap(),
            "npx jest --findRelatedTests 'src/cart.ts'"
        );
        assert_eq!(
            narrow(
                "npx vitest run --reporter=dot",
                d.path(),
                &["src/cart.ts".into()],
                &is_test
            )
            .unwrap(),
            "npx vitest related --run --reporter=dot 'src/cart.ts'"
        );
        assert!(narrow("cargo test", d.path(), &["src/lib.rs".into()], &is_test).is_none());
    }

    #[test]
    fn component_commands_narrow_inside_their_folder() {
        let d = tree(&[("svc/orders/total_test.go", "package orders")]);
        assert_eq!(
            narrow_command(
                "cd 'svc' && go test ./...",
                d.path(),
                &["svc/orders/total.go".into(), "web/a.ts".into()],
                &is_test
            )
            .unwrap(),
            "cd 'svc' && go test './orders/'"
        );
    }
}
