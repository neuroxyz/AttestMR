# Databases, caches and brokers

Real services rarely start on their own: a Spring Boot or Django
application checks its database at startup, and integration tests expect a
cache or a broker. AttestMR starts those next to the tests, from their usual
images, on a private network that has no internet.

```toml
[project]
compose_file = "docker-compose.yml"   # take the services that have an image

[[project.services]]                  # or list them, or both
name = "db"
image = "postgres:16-alpine"
env = { POSTGRES_PASSWORD = "test" }

[project.env]                         # point the application at them
SPRING_DATASOURCE_URL = "jdbc:postgresql://db:5432/postgres"
SPRING_DATASOURCE_USERNAME = "postgres"
SPRING_DATASOURCE_PASSWORD = "test"
```

Each service is reachable by its name (`db` above). From a Compose file,
entries with an `image` become services; entries built from the repository
(`build:`) are the application itself and are left out. Environment,
`command` and `healthcheck` are taken over, with `${VAR:-default}` resolved
to its default. A configured service replaces a Compose one of the same
name.

They are used by:
- the project's own test commands, coverage and mutation testing;
- hidden acceptance tests, whether they call functions or test the running
  service from outside;
- breaking-API calls against the running service.

## Start order and readiness

Services start before the application, and each must be ready before
anything that depends on it starts. A service is ready when its `ready`
command succeeds inside it, polled for up to three minutes. Images with
known tools get one by default: postgres, mysql, mariadb, redis, valkey,
mongo, rabbitmq, elasticsearch and opensearch. A Compose `healthcheck` is
used as is. For other images, set `ready`, for example
`ready = "kafka-topics.sh --bootstrap-server localhost:9092 --list"`.

## How services are confined

Services run third-party images the team chose, not code from the merge
request, so they run as those images expect:
- their own entrypoint and account, with a writable container filesystem;
- no access to the repository;
- the same CPU, memory and process limits as the tests;
- only the capabilities needed to switch accounts (`CHOWN`, `SETUID`,
  `SETGID`, `FOWNER`, `DAC_OVERRIDE`), with `no-new-privileges`;
- a private network shared only with the tests and the application.

The service list and the Compose file are read from the run's **base
branch**. A merge request that edits them gets its changes applied once it
is merged, not during its own check.

## Testcontainers

Tests that start containers themselves (Testcontainers) need a Docker
daemon, which the sandbox does not give the code under test. Run the same
images as services instead and point the tests at them, for example with a
Spring profile that reads `SPRING_DATASOURCE_URL`.
