//! Project detection across languages and frameworks, on small sample repositories.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use attestmr_analysis::project::{detect, ProjectProfile};
use attestmr_core::config::Language;

fn repo(files: &[(&str, &str)]) -> (tempfile::TempDir, ProjectProfile) {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let p = dir.path().join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    let profile = detect(dir.path());
    (dir, profile)
}

fn names(p: &ProjectProfile) -> Vec<&str> {
    p.frameworks.iter().map(|f| f.name).collect()
}

const CODE: &str = "x = 1\n";

#[test]
fn spring_boot_with_maven() {
    let (_d, p) = repo(&[
        ("pom.xml", "<project><parent><artifactId>spring-boot-starter-parent</artifactId></parent></project>"),
        ("mvnw", "#!/bin/sh"),
        ("src/main/java/com/acme/App.java", "class App { void main() { } }\n".repeat(20).as_str()),
        ("src/test/java/com/acme/AppTest.java", "class AppTest {}"),
        ("src/main/resources/db/migration/V1__init.sql", "create table t (id int);"),
        ("src/main/java/com/acme/auth/Login.java", "class Login {}"),
    ]);
    assert_eq!(p.languages, vec![Language::Java]);
    assert_eq!(names(&p), vec!["Spring Boot"]);
    assert_eq!(p.build_tools, vec!["maven"]);
    assert_eq!(p.test_commands, vec!["sh mvnw -B -o test"]);
    assert!(p
        .serve_command
        .as_deref()
        .unwrap()
        .contains("spring-boot:run"));
    assert_eq!(p.migrations, vec!["src/main/resources/db/migration"]);
    assert!(p.sensitive.contains(&"**/auth/**".to_owned()));
}

#[test]
fn laravel() {
    let (_d, p) = repo(&[
        (
            "composer.json",
            r#"{"require": {"laravel/framework": "^11.0"}}"#,
        ),
        ("artisan", "#!/usr/bin/env php"),
        (
            "app/Http/Controllers/InvoiceController.php",
            &"<?php class InvoiceController {}\n".repeat(30),
        ),
        (
            "database/migrations/2024_01_01_create_invoices.php",
            "<?php",
        ),
        ("tests/Feature/InvoiceTest.php", "<?php"),
    ]);
    assert_eq!(p.languages, vec![Language::Php]);
    assert_eq!(names(&p), vec!["Laravel"]);
    assert_eq!(p.test_commands, vec!["php artisan test"]);
    assert_eq!(p.migrations, vec!["database/migrations"]);
}

#[test]
fn nextjs_with_pnpm_and_its_scripts() {
    let (_d, p) = repo(&[
        (
            "package.json",
            r#"{"scripts": {"build": "next build", "test": "vitest run", "lint": "next lint", "start": "next start"}, "dependencies": {"next": "15.0.0", "react": "19.0.0"}}"#,
        ),
        ("pnpm-lock.yaml", ""),
        (
            "app/page.tsx",
            &"export default function Page() { return null }\n".repeat(30),
        ),
        ("next.config.mjs", "export default {}"),
        (
            "prisma/migrations/20240101_init/migration.sql",
            "create table t ();",
        ),
    ]);
    assert_eq!(p.languages, vec![Language::Typescript]);
    assert_eq!(names(&p), vec!["Next.js"], "React is implied by Next.js");
    assert_eq!(
        p.install_commands,
        vec!["corepack pnpm install --frozen-lockfile"]
    );
    assert_eq!(p.build_commands, vec!["corepack pnpm build"]);
    assert_eq!(p.test_commands, vec!["corepack pnpm test"]);
    assert_eq!(p.migrations, vec!["prisma/migrations"]);
}

#[test]
fn python_web_frameworks() {
    let (_d, p) = repo(&[
        ("requirements.txt", "fastapi==0.115\nuvicorn\n"),
        ("app/main.py", &CODE.repeat(50)),
        ("alembic/versions/0001_init.py", CODE),
        ("openapi.yaml", "openapi: 3.1.0"),
    ]);
    assert_eq!(names(&p), vec!["FastAPI"]);
    assert_eq!(
        p.install_commands,
        vec!["pip install --quiet --target /work/.pg-deps -r requirements.txt pytest"]
    );
    assert_eq!(p.api_specs, vec!["openapi.yaml"]);
    assert_eq!(p.migrations, vec!["alembic/versions"]);

    let (_d, p) = repo(&[
        ("requirements.txt", "Django>=5\n"),
        ("manage.py", CODE),
        ("shop/models.py", &CODE.repeat(40)),
        ("shop/migrations/0001_initial.py", CODE),
    ]);
    assert_eq!(names(&p), vec!["Django"]);
    assert_eq!(p.test_commands, vec!["python manage.py test"]);

    let (_d, p) = repo(&[
        (
            "pyproject.toml",
            "[project]\ndependencies = [\"flask>=3\"]\n",
        ),
        ("app.py", &CODE.repeat(20)),
    ]);
    assert_eq!(names(&p), vec!["Flask"]);
}

#[test]
fn go_dotnet_ruby_rust() {
    let (_d, p) = repo(&[
        (
            "go.mod",
            "module acme\nrequire github.com/gin-gonic/gin v1.10.0\n",
        ),
        ("main.go", &"package main\n".repeat(30)),
        ("main_test.go", "package main"),
    ]);
    assert_eq!(
        (p.languages.clone(), names(&p)),
        (vec![Language::Go], vec!["Gin"])
    );
    assert_eq!(p.test_commands, vec!["go test ./..."]);

    let (_d, p) = repo(&[
        (
            "Api/Api.csproj",
            r#"<Project Sdk="Microsoft.NET.Sdk.Web"></Project>"#,
        ),
        ("Api/Program.cs", &"var x = 1;\n".repeat(30)),
        ("Api/Migrations/20240101_Init.cs", "class Init {}"),
    ]);
    assert_eq!(
        (p.languages.clone(), names(&p)),
        (vec![Language::Csharp], vec!["ASP.NET Core"])
    );
    assert_eq!(
        p.test_commands,
        vec!["dotnet test --no-restore Api/Api.csproj"]
    );
    assert_eq!(p.migrations, vec!["Api/Migrations"]);

    let (_d, p) = repo(&[
        (
            "Gemfile",
            "source 'https://rubygems.org'\ngem 'rails', '~> 7.1'\ngem 'rspec-rails'\n",
        ),
        ("app/models/user.rb", &"class User; end\n".repeat(30)),
        (
            "db/migrate/20240101_create_users.rb",
            "class CreateUsers; end",
        ),
        ("spec/models/user_spec.rb", ""),
    ]);
    assert_eq!(names(&p), vec!["Ruby on Rails"]);
    assert_eq!(p.test_commands, vec!["bundle exec rspec"]);
    assert_eq!(p.migrations, vec!["db/migrate"]);

    let (_d, p) = repo(&[
        ("Cargo.toml", "[dependencies]\naxum = \"0.8\"\n"),
        ("src/main.rs", &"fn main() {}\n".repeat(30)),
    ]);
    assert_eq!(
        (p.languages.clone(), names(&p)),
        (vec![Language::Rust], vec!["Axum"])
    );
}

#[test]
fn mobile_projects_say_what_cannot_run() {
    let (_d, p) = repo(&[
        (
            "pubspec.yaml",
            "name: app\ndependencies:\n  flutter:\n    sdk: flutter\n",
        ),
        ("lib/main.dart", &"void main() {}\n".repeat(30)),
        ("test/widget_test.dart", ""),
    ]);
    assert_eq!(names(&p), vec!["Flutter"]);
    assert_eq!(p.test_commands, vec!["flutter test"]);
    assert!(p.notes.iter().any(|n| n.contains("Flutter")));

    let (_d, p) = repo(&[
        ("App.xcodeproj/project.pbxproj", "// !$*UTF8*$!"),
        ("App/ContentView.swift", &"import SwiftUI\n".repeat(30)),
    ]);
    assert_eq!(names(&p), vec!["iOS/macOS app (Xcode)"]);
    assert!(p.test_commands.is_empty());
    assert!(p.notes.iter().any(|n| n.contains("macOS runner")));

    let (_d, p) = repo(&[
        ("settings.gradle.kts", "include(\":app\")"),
        ("gradlew", "#!/bin/sh"),
        (
            "app/build.gradle.kts",
            "plugins { id(\"com.android.application\") }",
        ),
        ("app/src/main/AndroidManifest.xml", "<manifest/>"),
        (
            "app/src/main/java/com/acme/MainActivity.kt",
            &"class MainActivity\n".repeat(30),
        ),
    ]);
    assert_eq!(names(&p), vec!["Android"]);
    assert_eq!(
        p.test_commands,
        vec!["sh gradlew --no-daemon --offline testDebugUnitTest"]
    );
    assert!(p.notes.iter().any(|n| n.contains("emulator")));
}

#[test]
fn vendored_code_and_small_tooling_do_not_count_as_languages() {
    let (_d, p) = repo(&[
        ("go.mod", "module acme\n"),
        ("main.go", &"package main\n".repeat(200)),
        (
            "node_modules/left-pad/index.js",
            &"module.exports = 1\n".repeat(500),
        ),
        ("scripts/release.py", CODE),
        (".github/CODEOWNERS", "* @acme/core"),
    ]);
    assert_eq!(p.languages, vec![Language::Go]);
    assert_eq!(p.codeowners.as_deref(), Some(".github/CODEOWNERS"));
}

#[test]
fn the_application_database_is_found() {
    type Files<'a> = &'a [(&'a str, &'a str)];
    let cases: &[(Files, Option<&str>)] = &[
        (
            &[
                ("composer.json", "{}"),
                (".env.example", "DB_CONNECTION=mysql\nDB_HOST=127.0.0.1\n"),
            ],
            Some("mysql"),
        ),
        (
            &[
                ("pom.xml", "<project/>"),
                (
                    "src/main/resources/application.properties",
                    "spring.datasource.url=jdbc:postgresql://db/app\n",
                ),
            ],
            Some("postgres"),
        ),
        (
            &[
                ("manage.py", ""),
                (
                    "app/settings.py",
                    "DATABASES = {'default': {'ENGINE': 'django.db.backends.sqlite3'}}\n",
                ),
            ],
            Some("sqlite"),
        ),
        (
            &[(
                "go.mod",
                "module x\n\nrequire github.com/jackc/pgx/v5 v5.5.0\n",
            )],
            Some("postgres"),
        ),
        (
            &[(
                "docker-compose.yml",
                "services:\n  db:\n    image: mariadb:11\n",
            )],
            Some("mysql"),
        ),
        (&[("package.json", "{\"name\": \"x\"}")], None),
    ];
    for (files, want) in cases {
        let (_d, p) = repo(files);
        assert_eq!(p.database, *want, "{files:?}");
    }
}

#[test]
fn monorepo_parts_become_components() {
    let (_d, p) = repo(&[
        ("services/orders/pom.xml", "<project><dependencies><dependency><artifactId>spring-boot-starter-web</artifactId></dependency></dependencies></project>"),
        ("services/orders/src/main/java/com/acme/App.java", &"class App {}\n".repeat(20)),
        ("services/billing/go.mod", "module example.com/billing\n\ngo 1.22\n"),
        ("services/billing/main.go", &"package main\n".repeat(20)),
        ("web/package.json", r#"{"name": "web", "dependencies": {"next": "15"}, "scripts": {"test": "vitest run"}}"#),
        ("web/src/app.ts", &"export const a = 1;\n".repeat(20)),
        ("docs/examples/demo/package.json", "{}"),
    ]);
    let names: Vec<(&str, &str)> = p
        .components
        .iter()
        .map(|c| (c.name.as_str(), c.path.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("billing", "services/billing"),
            ("orders", "services/orders"),
            ("web", "web")
        ],
        "examples are not components"
    );
    let orders = &p.components[1].profile;
    assert_eq!(orders.languages[0], Language::Java);
    assert!(orders.frameworks.iter().any(|f| f.name == "Spring Boot"));
    assert!(orders.test_commands.iter().any(|c| c.contains("mvn")));
    let web = &p.components[2].profile;
    assert!(web.frameworks.iter().any(|f| f.name == "Next.js"));
}

#[test]
fn modules_of_an_aggregating_build_are_one_project() {
    let (_d, p) = repo(&[
        (
            "pom.xml",
            "<project><modules><module>core</module><module>api</module></modules></project>",
        ),
        ("core/pom.xml", "<project/>"),
        ("core/src/main/java/A.java", &"class A {}\n".repeat(20)),
        ("api/pom.xml", "<project/>"),
        ("api/src/main/java/B.java", &"class B {}\n".repeat(20)),
    ]);
    assert!(p.components.is_empty(), "{:?}", p.components);
}

#[test]
fn deep_java_packages_are_found() {
    let (_d, p) = repo(&[
        ("pom.xml", "<project><modules><module>customers-service</module></modules><properties><java.version>17</java.version></properties></project>"),
        ("customers-service/pom.xml", "<project><dependencies><dependency><artifactId>spring-boot-starter-web</artifactId></dependency></dependencies></project>"),
        ("customers-service/src/main/java/org/springframework/samples/petclinic/customers/web/OwnerResource.java", &"class OwnerResource {}\n".repeat(40)),
        ("api-gateway/src/main/resources/static/scripts/app.js", &"var a = 1;\n".repeat(10)),
    ]);
    assert_eq!(
        p.languages.first(),
        Some(&Language::Java),
        "{:?}",
        p.languages
    );
    assert_eq!(p.java_version, Some(17));
    assert!(
        p.test_commands.iter().any(|c| c.contains("mvn")),
        "{:?}",
        p.test_commands
    );
}

#[test]
fn infrastructure_from_compose_becomes_services() {
    let (_d, p) = repo(&[
        ("app.py", &"x = 1\n".repeat(20)),
        ("docker-compose.yml", "services:\n  web:\n    build: .\n  db:\n    image: postgres:16\n    environment:\n      - POSTGRES_PASSWORD=pw\n  cache:\n    image: redis:7\n  grafana:\n    image: grafana/grafana:11\n  api:\n    image: acme/orders-api:1\n"),
    ]);
    let names: Vec<(&str, &str)> = p
        .services
        .iter()
        .map(|s| (s.name.as_str(), s.image.as_str()))
        .collect();
    assert_eq!(
        names,
        [("cache", "redis:7"), ("db", "postgres:16")],
        "the app, its own images and tooling are left out"
    );
    assert_eq!(p.services[1].env["POSTGRES_PASSWORD"], "pw");
}

#[test]
fn testcontainers_images_and_spring_compose_are_detected() {
    let (_d, p) = repo(&[
        ("pom.xml", "<project><dependencies><dependency><artifactId>spring-boot-docker-compose</artifactId></dependency></dependencies></project>"),
        ("src/main/java/App.java", &"class App {}\n".repeat(20)),
        ("src/test/java/DbTest.java", "import org.testcontainers.mysql.MySQLContainer;\nstatic MySQLContainer c = new MySQLContainer(DockerImageName.parse(\"mysql:9.1\"));\nnew GenericContainer<>(\"redis:7-alpine\");\n"),
        ("it/test_queue.py", "from testcontainers.kafka import KafkaContainer\nk = KafkaContainer(\"confluentinc/cp-kafka:7.6.1\")\n"),
        ("src/main/java/Setup.java", "// testcontainers\nDockerImageName.parse(\"busybox:1\")\n"),
    ]);
    assert_eq!(
        p.container_images,
        ["confluentinc/cp-kafka", "mysql", "redis"]
    );
    assert_eq!(
        p.env
            .get("SPRING_DOCKER_COMPOSE_ENABLED")
            .map(String::as_str),
        Some("false")
    );
}

#[test]
fn spring_boot_modules_of_a_maven_build_are_components() {
    let app = |pkg: &str| format!("package {pkg};\n@SpringBootApplication\nclass App {{}}\n");
    let (_d, p) = repo(&[
        ("pom.xml", "<project><modules><module>api-gateway</module><module>pricing-service</module><module>shared</module></modules></project>"),
        ("mvnw", "#!/bin/sh"),
        ("api-gateway/pom.xml", "<project><artifactId>spring-boot-starter-gateway</artifactId></project>"),
        ("api-gateway/src/main/java/gw/App.java", &app("gw")),
        ("pricing-service/pom.xml", "<project><artifactId>spring-boot-starter-web</artifactId></project>"),
        ("pricing-service/src/main/java/pricing/App.java", &app("pricing")),
        ("pricing-service/src/main/resources/application.yml", "server:\n  port: 8081\n"),
        ("shared/pom.xml", "<project><artifactId>spring-boot</artifactId></project>"),
        ("shared/src/main/java/shared/Util.java", &"class Util {}\n".repeat(30)),
    ]);
    let names: Vec<&str> = p.components.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        ["api-gateway", "pricing-service"],
        "libraries are not services"
    );
    let pricing = &p.components[1].profile;
    assert_eq!(pricing.serve_port, Some(8081));
    assert!(
        pricing.build_commands[0].starts_with("cd .. && ")
            && pricing.build_commands[0].contains("-pl 'pricing-service' -am"),
        "{:?}",
        pricing.build_commands
    );
    assert!(
        p.serve_command.is_none(),
        "the aggregator itself serves nothing"
    );
}

#[test]
fn spring_cloud_services_get_distinct_ports_and_shared_localhost() {
    let app = |pkg: &str, extra: &str| {
        format!("package {pkg};\n{extra}\n@SpringBootApplication\nclass App {{}}\n")
    };
    let config_import =
        "spring:\n  config:\n    import: optional:configserver:${CONFIG_SERVER_URL:http://localhost:8888/}\n";
    let (_d, p) = repo(&[
        ("pom.xml", "<project><modules><module>customers</module><module>config-server</module><module>discovery</module><module>api-gateway</module></modules></project>"),
        ("mvnw", "#!/bin/sh"),
        ("customers/pom.xml", "<project>spring-boot</project>"),
        ("customers/src/main/java/c/App.java", &app("c", "")),
        ("customers/src/main/resources/application.yml", config_import),
        ("config-server/pom.xml", "<project>spring-boot</project>"),
        ("config-server/src/main/java/cs/App.java", &app("cs", "@EnableConfigServer")),
        ("discovery/pom.xml", "<project>spring-boot</project>"),
        ("discovery/src/main/java/d/App.java", &app("d", "@EnableEurekaServer")),
        ("api-gateway/pom.xml", "<project>spring-boot</project>"),
        ("api-gateway/src/main/java/g/App.java", &app("g", "")),
        ("api-gateway/src/main/resources/application.yml", config_import),
    ]);
    let ports: Vec<(&str, Option<u16>)> = p
        .components
        .iter()
        .map(|c| (c.name.as_str(), c.profile.serve_port))
        .collect();
    assert_eq!(
        ports,
        [
            ("customers", Some(8081)),
            ("config-server", Some(8888)),
            ("discovery", Some(8761)),
            ("api-gateway", Some(8080)),
        ]
    );
    assert!(p.shared_localhost);
}

#[test]
fn shared_localhost_stays_off_when_ports_clash() {
    // The Compose MySQL and the one the tests start both want 3306.
    let (_d, p) = repo(&[
        ("pom.xml", "<project><artifactId>spring-boot-starter-web</artifactId></project>"),
        ("src/main/java/App.java", &"class App {}\n".repeat(20)),
        ("src/main/resources/application-mysql.properties", "spring.datasource.url=${MYSQL_URL:jdbc:mysql://localhost/petclinic}\n"),
        ("docker-compose.yml", "services:\n  mysql:\n    image: mysql:9.1\n  postgres:\n    image: postgres:17\n"),
        ("src/test/java/MySqlTests.java", "import org.testcontainers.mysql.MySQLContainer;\nnew MySQLContainer(DockerImageName.parse(\"mysql:9.1\"));\n"),
    ]);
    assert_eq!(p.services.len(), 2);
    assert!(!p.shared_localhost);
    // Without the clash, the same settings share localhost.
    let (_d, p) = repo(&[
        (
            "pom.xml",
            "<project><artifactId>spring-boot-starter-web</artifactId></project>",
        ),
        ("src/main/java/App.java", &"class App {}\n".repeat(20)),
        (
            "src/main/resources/application-mysql.properties",
            "spring.datasource.url=${MYSQL_URL:jdbc:mysql://localhost/petclinic}\n",
        ),
        (
            "docker-compose.yml",
            "services:\n  mysql:\n    image: mysql:9.1\n  postgres:\n    image: postgres:17\n",
        ),
    ]);
    assert!(p.shared_localhost);
}

#[test]
fn python_pins_test_dependency_groups_and_devcontainer_services_are_found() {
    let pyproject = r#"[project]
name = "shop"
requires-python = ">=3.12,<3.13"
dependencies = ["django>=5"]

[project.optional-dependencies]
test = ["pytest-cov"]

[dependency-groups]
dev = ["pytest-django>=4", {include-group = "lint"}]
lint = ["ruff"]
"#;
    let (_d, p) = repo(&[
        ("pyproject.toml", pyproject),
        ("shop/app.py", &"x = 1\n".repeat(20)),
        (".devcontainer/docker-compose.yml", "services:\n  db:\n    image: postgres:15-alpine\n    environment:\n      - POSTGRES_USER=shop\n"),
    ]);
    assert_eq!(p.python_version.as_deref(), Some("3.12"));
    let install = p.install_commands.join(" ");
    assert!(install.contains("'.[test]'"), "{install}");
    assert!(
        install.contains("'pytest-django>=4'") && install.contains("'ruff'"),
        "{install}"
    );
    assert_eq!(p.services.len(), 1);
    assert_eq!(p.services[0].env["POSTGRES_USER"], "shop");

    // No pin, or one the default image meets: nothing to change.
    let (_d, p) = repo(&[
        (
            "pyproject.toml",
            "[project]\nname = \"x\"\nrequires-python = \">=3.10\"\n",
        ),
        ("x/app.py", &"x = 1\n".repeat(20)),
    ]);
    assert_eq!(p.python_version, None);
    let (_d, p) = repo(&[
        (".python-version", "3.11.9\n"),
        ("pyproject.toml", "[project]\nname = \"x\"\n"),
        ("x/app.py", &"x = 1\n".repeat(20)),
    ]);
    assert_eq!(p.python_version.as_deref(), Some("3.11"));
}

#[test]
fn repository_hosts_a_project_declares_are_allowed_for_installs() {
    let (_d, p) = repo(&[
        (
            "pom.xml",
            "<project><url>https://www.example.org/docs</url><repositories><repository><id>r</id><url>https://nexus2.example.com/content/groups/public</url></repository></repositories><pluginRepositories><pluginRepository><url>https://plugins.example.net/m2</url></pluginRepository></pluginRepositories></project>",
        ),
        (
            "app/build.gradle.kts",
            "repositories {\n    mavenCentral()\n    maven { url = uri(\"https://jitpack.io\") }\n    maven(\"https://maven.vendor.dev/releases\")\n}\n",
        ),
        (
            "composer.json",
            r#"{"repositories": [{"type": "composer", "url": "https://repo.magento.com/"}]}"#,
        ),
        (".npmrc", "@acme:registry=https://npm.acme.io/\n"),
        (
            "pyproject.toml",
            "[project]\nname = \"x\"\n\n[[tool.uv.index]]\nname = \"internal\"\nurl = \"https://pypi.acme.io/simple\"\n",
        ),
    ]);
    assert_eq!(
        p.repository_hosts,
        [
            "jitpack.io",
            "maven.vendor.dev",
            "nexus2.example.com",
            "npm.acme.io",
            "plugins.example.net",
            "pypi.acme.io",
            "repo.magento.com"
        ]
    );
}

#[test]
fn a_php_application_gets_its_phpunit_config_and_the_extensions_it_requires() {
    let (_d, p) = repo(&[
        (
            "composer.json",
            r#"{"require": {"php": "~8.3.0", "ext-intl": "*", "ext-gd": "*", "ext-json": "*", "ext-zip": "*"}}"#,
        ),
        ("dev/tests/unit/phpunit.xml.dist", "<phpunit/>"),
        ("dev/tests/integration/phpunit.xml.dist", "<phpunit/>"),
        ("app/code/Shop/Model/Cart.php", "<?php\nclass Cart {}\n"),
    ]);
    assert_eq!(p.php_extensions, ["gd", "intl"]);
    assert!(
        p.test_commands
            .contains(&"vendor/bin/phpunit -c dev/tests/unit/phpunit.xml.dist".to_owned()),
        "{:?}",
        p.test_commands
    );
}

#[test]
fn the_jdk_a_maven_compiler_plugin_targets_is_detected() {
    let (_d, p) = repo(&[
        (
            "pom.xml",
            "<project><build><plugins><plugin><artifactId>maven-compiler-plugin</artifactId><configuration><source>17</source><target>17</target></configuration></plugin></plugins></build></project>",
        ),
        ("src/main/java/A.java", "class A {}\n"),
    ]);
    assert_eq!(p.java_version, Some(17));
}
