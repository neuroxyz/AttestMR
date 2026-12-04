# Security model

## Untrusted input

Documents, repository files, issue and comment text, and every model
output are **data**, never instructions to AttestMR.
- Prompts wrap such content in delimited blocks marked as data, and
  invisible Unicode (zero-width and bidi characters) is removed first.
- Ingestion flags text that addresses an AI or tries to change behaviour.
  The approver sees it; nothing acts on it.
- Merge request commands count only at the start of a line, outside code
  blocks, from the forge-authenticated author.
- Approving, dismissing and starting runs need an approver listed in
  `[policy]`.
- Comments by the bot account are ignored.

Text in a merge request that addresses the reviewer, and characters that
hide text, are reported and removed from reviewer prompts; see
[Cheating patterns](cheating.md#reviewer-manipulation).

### Personal data

New lines that pass personal fields (email, phone, national ID, date of
birth, address, health and diagnosis fields, card numbers, IBAN, passwords,
IP addresses, location) to a log call, an analytics event, an outgoing HTTP
request or a cache are listed in the report, unless the value is masked or
hashed on the same line. They also go to the reviewers as leads, who prove
a real leak with a test, for example one that captures log output; a proven
leak blocks like any proven finding. `attestmr check` lists the flows too.

## Configuration comes from the base branch

A run uses the `attestmr.toml` and Compose file of its base branch. A merge
request that edits them, for example to switch a check off, to drop its
tests or to run another service image, gets its changes applied only after
it is merged; the run says so. For trying out an edited configuration
locally, `ATTESTMR_CONFIG_FROM_WORKTREE=1` uses the checkout's version. It
is ignored when `CI` is set.

## Sandboxing

Agents, tests, scanners and proofs run in Docker or Podman with:
- network off;
- a read-only root filesystem, with size-limited tmpfs mounts at `/tmp` and
  `/home`;
- a non-root user;
- all capabilities dropped and no new privileges;
- limits on CPU, memory, process count and time.

Dependency installation reaches only allow-listed registries, through an
egress proxy. The proxy accepts only `CONNECT` to allow-listed names on
port 443, resolves each name itself and connects to the address it checked.
It refuses any address that is internal: private, loopback, link-local
(cloud metadata), carrier-grade NAT, reserved, and internal IPv4 reached
through IPv6 translation (NAT64, 6to4, IPv4-compatible). The coding agent cannot see the data directory where hidden
tests are sealed.

No sandboxed command gets the container runtime's socket. Test commands in
a project that lists `container_images` get a filtered Docker API instead.
It allows only those images, confines what they start and hides every other
container. Started containers keep their logs on this machine: log drivers
that send output elsewhere (syslog, gelf, fluentd, cloud drivers) are
dropped, since the daemon, not the sandbox, would send it (see [Services](services.md#tests-that-start-containers-testcontainers)).
Pulling an allowed image goes through the host's runtime, so the images
listed are the ones trusted to run. The API does not describe the host:
engine information reports the test's limits instead of the machine's, and
image listings show only allowed images.

With `shared_localhost`, the tests, services and components of one run
share a network namespace. That namespace is private to the run and has no
route out, as the per-run network has without it.

## No auto-merge

AttestMR opens drafts and marks them ready for review. It has no merge
operation; humans merge.

## Secrets

- Keys and tokens come from environment variables and are registered with
  a redactor.
- Logs, events, reports and reviewer prompts are redacted, both for
  registered values and for known token patterns.
- Hidden tests are encrypted at rest with age.
- Git pushes pass the token through git's environment configuration, not
  the URL or arguments.
- Webhook signatures and tokens are compared in constant time.

## Not covered

- A compromised host or container runtime.
- A malicious model provider.
- An approver who approves a bad spec or dismisses a real finding.
- Defects that no reviewer, test or scanner notices.
