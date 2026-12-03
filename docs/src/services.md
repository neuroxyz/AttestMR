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

## Tests that start containers (Testcontainers)

Tests that start their own containers work once their images are listed:

```toml
[project]
container_images = ["mysql", "postgres:16", "confluentinc/cp-kafka"]
```

`attestmr init` fills this in from the images the test code names. An entry
without a tag allows every tag of that image.

The tests never get the real Docker socket. `DOCKER_HOST` points at a
filtered Docker API that AttestMR serves for that one test command:

- Only listed images can be pulled or started.
- A started container gets no host mounts, devices, privileges or host
  namespaces. It gets the test command's CPU, memory and process limits,
  and only the capabilities a database needs to drop to its own account.
- It shares the test container's network, so the test reaches it on
  `localhost` at its own port, and it has no network the test lacks.
- The tests can see and control only the containers they started.
  Everything they started is removed when the command ends.
- Image builds, Docker Compose, volumes on host paths and every other
  Docker call are refused, with a message naming the call.
- What the API reports about the engine leaves out the host: `docker info`
  shows the test's own CPU and memory limits and no host name, kernel,
  paths, registries or container counts, and only listed images appear in
  `docker images`.

Only commands that build or run tests get this API: never installs (which
have registry access) and never the coding agent.

Spring Boot's own Docker Compose support (`spring-boot-docker-compose`)
needs the `docker compose` command and is not supported. `init` turns it off
with `SPRING_DOCKER_COMPOSE_ENABLED = "false"`, and the Compose services run
as services instead. Tests that expect them on `localhost` work with
[shared localhost](#shared-localhost); otherwise give the service name in
their URL, e.g. `POSTGRES_URL = "jdbc:postgresql://postgres/app"`.

## Shared localhost

Settings written for a developer machine reach the database on
`localhost:5432`, the config server on `localhost:8888` and so on. With

```toml
[project]
shared_localhost = true
```

the tests, the services and the other components of the system share one
network namespace, so those settings work unchanged. Each is still reachable
by its name too, and the namespace still has no route out. Every service
must listen on its own port: two databases on 5432, or a database on the
port a Testcontainers image also uses, cannot share it.

`init` turns this on when the application's settings point at `localhost`
on a port that one of the services or components uses, and no two of them,
including the images the tests start, share a port.
