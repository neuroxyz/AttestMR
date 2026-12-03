# Monorepos and combined codebases

A repository with several parts (services in different languages, a
frontend, shared libraries) is described as components. `attestmr init`
finds them: every folder with a build of its own (`pom.xml`,
`build.gradle`, `package.json`, `go.mod`, `pyproject.toml`, `Cargo.toml`,
`*.csproj`, `composer.json`, `Gemfile`, `pubspec.yaml`, `Package.swift`)
becomes one, with its own detected commands. Modules of an aggregating
build (a Maven parent with `<modules>`, a Gradle build with
`settings.gradle`, Cargo, npm or pnpm workspaces, `go.work`, a .NET
solution) stay one project. Folders named `examples`, `fixtures`, `docs`
or `tests` are left out.

```toml
[[project.components]]
name = "orders"
path = "services/orders"
languages = ["java"]
install_commands = ["mvn -B dependency:go-offline"]
test_commands = ["mvn -B -o test"]
serve_command = "mvn -B -o spring-boot:run"
serve_port = 8080

[[project.components]]
name = "web"
path = "web"
languages = ["typescript"]
install_commands = ["npm ci"]
test_commands = ["npm test"]
```

Commands run from the component's folder, in its language's image, with
the project's [services](services.md) and environment.

| Check | In a monorepo |
|---|---|
| Build, tests, coverage | every component the change touches, each with its own toolchain; coverage paths become repository-relative |
| Review proofs | in the component that holds the proof file, with its own build |
| Refactor and performance proofs | on a copy of the component's folder, so its build is at the root |
| Mutation testing | the component with the most changed lines |
| Hidden tests and API calls | the component that starts a service or CLI (the first such one), since hidden tests are written from the spec before any code exists |
| Cheating, security, migrations, review | the whole change |

A change that touches no component runs the top-level commands, if there
are any. The configuration and the services are read from the base branch,
so a merge request cannot add or change components for its own check.

Known limits: a multi-module Maven or Gradle build inside one component is
built as a whole for tests and proofs, but the refactor and performance
proofs compile only the module's own folder; modules that depend on sibling
modules are listed as not compared.

## Services inside one Maven build

In a root Maven build whose modules are Spring Boot applications (the usual
Spring Cloud layout), `init` makes each application module a component.
Library modules are left out. For each component:

- It installs from the root.
- It builds with `package -DskipTests -pl <module> -am`, offline.
- It tests with `test -pl <module> -am`.
- It starts from its own jar, on the `server.port` in its configuration.
  A module whose port lives elsewhere (a config repository) gets the Spring
  Cloud default its role implies, 8761 for a Eureka server and 8888 for a
  config server, or else the next free port from 8080, the gateway first.

The aggregator itself gets no `serve_command`.

## Black-box tests across services

Black-box hidden tests call one component, `entry_component` (`init` picks
a component named like a gateway; otherwise the first that serves). Every
other component with a `serve_command` is built in its own image and started
next to it, reachable by its component name. A gateway configured with
`http://pricing:8081` therefore reaches the `pricing` component, and a bug
behind the gateway fails the test.

```toml
[project]
entry_component = "api-gateway"
```

Service discovery and configuration servers (Eureka, Spring Cloud Config)
are components too. A system whose services find them on `localhost`, as
Spring Cloud does by default, runs with
[shared localhost](services.md#shared-localhost), which `init` turns on for
it. Otherwise point the services at them by name in each component's
`env`.

A component the tests do not need, or one that only starts with real
credentials, can stay out:

```toml
[[project.components]]
name = "genai-service"
companion = false
```

A companion that fails to build or start fails the run with its own
output, since the system under test is then incomplete.

