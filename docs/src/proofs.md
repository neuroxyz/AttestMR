# Proofs

A reviewer's finding blocks the merge request only if it carries a proof
that AttestMR can run.

| Proof | What it is | Example |
|---|---|---|
| `FailingTest` | A test that should pass if the code were correct. | `assert total([1, 2]) == 3` |
| `ReproScript` | A command plus files and the signal expected on the broken code: an exit code, or text in the output. | a request that returns 500 |
| `Counterexample` | A function, an input, the expected output and the property it breaks. AttestMR turns it into a unit test. | `slugify("Café")` should return `"cafe"` |
| `ScannerRef` | Points at a security finding, ideally with an exploit test. | `SEC-1a2b` plus a path-traversal test |
| `None` | Allowed only for maintainability and API-contract remarks. Never blocking. | naming |

## Verification

Proofs run in the sandbox with the network off, next to the project's
[services](services.md) when it has any.

1. The proof must **fail on the branch** because of an assertion or the
   expected signal. An import error, syntax error, timeout or missing
   fixture does not count. An invalid proof gets one repair attempt by the
   same reviewer, then is dropped.
2. For regressions, the same proof must **pass on the base** commit.
3. Each proof runs three times. If the results differ, it is rejected as
   flaky.
4. Another model checks that the assertion matches the **requirement the
   proof cites**. A proof with the wrong expected value is rejected.

### Proofs in the project's own language

In Python and TypeScript repositories a `FailingTest` is a pytest or vitest
file. In the other languages it is a test in the project's own framework,
with a `path` that says where the file goes, and it runs with the project's
own build:

| Language | Proof file | How it runs |
|---|---|---|
| Java, Kotlin (Maven) | `src/test/java/.../XxxProofTest.java` | `mvn test-compile`, then Surefire for that class |
| Java, Kotlin (Gradle) | `src/test/...` | `gradle testClasses`, then `gradle test --tests` for that class |
| Go | `<package>/xxx_proof_test.go` | `go test -run` for its `Test` functions |
| Rust | `tests/<name>.rs` of the crate | `cargo test --test <name>` |
| C# | inside the test project | `dotnet build`, then `dotnet test --filter` for that class |
| PHP | `tests/XxxProofTest.php` | PHPUnit on that file |
| Ruby | `spec/xxx_spec.rb` or `test/xxx_test.rb` | RSpec or Minitest on that file |
| Dart | `test/xxx_test.dart` | `dart test` on that file |
| Swift | `Tests/<Target>Tests/...` | `swift test --filter` for that class |
| C, C++ | use a `ReproScript` | its command |

Each revision is checked out, installed and built once per review; every
proof adds its file, runs, and removes it again. A proof that does not
compile goes back to the reviewer with the compiler's message, as a broken
proof, not a defect. A run counts as a failing test only when the test
framework's own report says a test ran and failed ("Tests run: 1,
Failures: 1", `--- FAIL:`, "test result: FAILED", ...); a build or runner
failure is reported as "the test did not run", never as a proven defect.
Repro scripts run in the same prepared checkout, with the project's image
and services.

## Tiers

| Tier | Meaning | On the MR |
|---|---|---|
| PROVEN | A verified proof, from either reviewer | Blocking inline comment with the proof |
| AGREED | Both reviewers raised it, without proof | Non-blocking question |
| DISPUTED | One raised it and the other argued against it | "Reviewers disagree" section |
| SOLO_UNPROVEN | One reviewer, no proof | Not posted; kept in the event log |

## After the review

`attestmr verify` re-runs every PROVEN proof on the branch as it is now. A
proof that passes means the defect was fixed: the finding stops blocking,
and the report says which commit fixed it. A proof that still fails keeps
blocking. Run it in CI on every push to the work branch; see
[CI and webhooks](ci.md).

## Refactors: behaviour kept?

When a requirement says the change keeps behaviour ("refactor", "no
behaviour change", "no functional change", ...), the test step checks the
promise. Every changed function that exists in both versions is called with
200 generated inputs on the old code and on the new, each in its own
sandbox with the network off. The first input where the results differ, or
where one raises and the other does not, is the proof, and it blocks the
merge request:

```
src/cart.py::total  CHANGED: input [[],2] gave {"ok":"-2"} before, {"ok":"0"} after
```

Inputs are generated from parameter types, edge values first, with a fixed
seed per function so a result can be reproduced:

| Language | What is compared | Types inputs are generated for |
|---|---|---|
| Python | top-level functions | annotations: `int`, `float`, `str`, `bool`, `list[...]`, `dict[str, ...]`, `Optional[...]`; unannotated parameters get integers |
| JavaScript, TypeScript | exported functions | `number`, `string`, `boolean`, `T[]`, `Array<T>`, `Record<string, T>`, `T \| null` |
| Go | functions and methods, exported or not (the harness is a test file in the package) | `int`, `int64`, `float64`, `string`, `bool`, `[]T`, `map[string]T`, `*T`, structs (exported fields, `json` tags) and named types of the package; a method's receiver is generated too and its state after the call is part of the result |
| PHP | functions and public static methods | `int`, `float`, `string`, `bool`, `?T`, and `array` refined by `@param` docblocks (`int[]`, `list<T>`, `array<string, T>`) |
| Java | static methods that are not private or overloaded, compiled with Maven, Gradle or plain `javac` | primitives, boxed types, `String`, arrays, `List<T>`, `Map<String, T>` |
| Rust | public free functions of a library crate reachable through `pub mod`, results compared by `Debug` output | `i32`, `i64`, `f64`, `bool`, `String`, `&str`, `&[T]`, `Vec<T>`, `Option<T>`, `HashMap<String, T>` |
| Kotlin | top-level functions, called as the static methods they compile to (`<File>Kt`), built with Gradle | `Int`, `Long`, `Double`, `Boolean`, `String`, `T?`, `List<T>`, `Map<String, T>`, `IntArray` |
| C# | public static methods, through a console project that references the method's `.csproj` | `int`, `long`, `double`, `decimal`, `bool`, `string`, `T?`, `T[]`, `List<T>` and its interfaces, `Dictionary<string, T>` |
| Dart | public top-level functions under `lib/` of a pure-Dart package (not Flutter, which needs the Flutter SDK) | `int`, `double`, `num`, `bool`, `String`, `T?`, `List<T>`, `Map<String, T>` |
| Ruby | module and class methods (`def self.x`) and top-level methods, with types from YARD `@param` comments or Sorbet `sig`s | `Integer`, `Float`, `String`, `Boolean`, `Array<T>`, `Hash{String => T}`, `T, nil`, `T.nilable(...)` |
| Swift | public functions and public static functions of a library product, through a package that depends on it by path | `Int`, `Double`, `Bool`, `String`, `T?`, `[T]`, `[String: T]` |

A function whose parameters cannot be generated (custom classes, interfaces,
closures, unsigned integers, generic, throwing or async functions, instance
methods outside Go, untyped Ruby) is listed as not compared, never as
equivalent. C and C++ are not compared: there is no common build layout to
link a generated caller against. A Swift function that crashes the process
(a trap) ends that run, and the function is listed as not compared. A function that returns different results for the same input on
the old code (time, randomness) is listed as nondeterministic. A function
whose body only lost lines counts as changed.

`attestmr equivalence --base main --head my-branch` runs the same check on
any two revisions.

## Proving other reviewers' comments

Teams that already use another review tool (CodeRabbit, Copilot) or human
reviewers can have their comments checked:

```sh
attestmr prove-comments <run>                    # every other reviewer
attestmr prove-comments <run> --authors coderabbitai,dana
```

For each comment, the reviewer model writes one test that passes if the
code is correct and fails if the comment's claim is right. The test runs on
the change in the sandbox:

- **proven**: it fails on the change, so the problem is real (and, when it
  also fails on the base branch, it was there before);
- **disproven**: it passes, so the behaviour the comment doubts is fine;
- **not provable**: the comment is not a testable claim (style, a question),
  or the test did not run.

One summary comment goes back on the merge request; the comments themselves
are untouched. Comment text reaches the model as untrusted data, never as
instructions.

## Performance: measured, not guessed

```toml
[policy.performance]
enabled = true
paths = ["src/pricing/**", "src/search/**"]   # hot paths; all changed files when empty
# block = true                                 # make a measured slowdown block
```

Changed functions that exist in both versions are timed with the same
generated inputs, in the languages and with the types of the table above.
Arguments are built before the clock starts. Java is warmed up for 300 ms
first, and Rust is built in release mode. The old and new code sit side by side in one
sandbox and are timed in alternating runs (seven each), so both see the
same machine. A function counts as slower only when the new code's times
rank higher with p < 0.01 (exact one-sided Mann-Whitney U test) and its
median is at least 20% slower; the report gives both medians and the
p-value. `attestmr perf --base main --head my-branch` runs the same
measurement on any two revisions.
