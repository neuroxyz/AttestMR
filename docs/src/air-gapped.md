# Air-gapped mode

Banks, telcos, government projects and healthcare companies often cannot
send code to a cloud service. With air-gapped mode, AttestMR runs entirely
on your own network: models on vLLM, Ollama or any OpenAI-compatible server,
a self-hosted forge, and internal package mirrors.

```toml
[privacy]
air_gapped = true
# Internal hosts whose names look public:
allowed_hosts = ["llm.acme.com.bd", "*.mirror.acme.com"]

[providers.local]
kind = "openai_compatible"
preset = "vllm"
base_url = "http://vllm.internal:8000/v1"
model = "qwen3-coder-30b"
roles = ["coder", "reviewer_a", "summary", "triage"]

[providers.local_b]
kind = "openai_compatible"
preset = "ollama"
base_url = "http://ollama.internal:11434/v1"
model = "llama3.3:70b"
roles = ["test_author", "reviewer_b", "judge"]

[sandbox]
# Internal mirrors (Nexus, Artifactory, devpi, Verdaccio, Athens, ...).
registries = ["nexus.internal"]

[forge]
kind = "gitlab"
base_url = "https://git.corp/api/v4"
project = "payments/ledger"
token_env = "GITLAB_TOKEN"
```

## What it enforces

**At start.** AttestMR refuses a configuration in which any model
provider, agent endpoint, forge or package registry is a public host, and
names each one. Private means loopback, private and link-local addresses
(10/8, 172.16/12, 192.168/16, fc00::/7, ...), single-label names such as
container names (`ollama`), names ending in `.internal`, `.local`, `.corp`,
`.lan`, `.home.arpa` or `.test`, and anything in `allowed_hosts`.

**At run time.** Every HTTP client in AttestMR (models, forge, package
lookups, embeddings) resolves names through a guard that refuses public
names, private-looking names that resolve to public addresses, and
redirects to public hosts. `git push` and the sandbox's egress proxy check
their targets the same way. Refreshing popular-package lists, which come
from public services, is refused.

## In the report

When the review ran air-gapped, the report says which self-hosted models
did the work, and that a report with no findings from smaller models is
weaker evidence. The executable proofs, hidden tests, cheating detector,
scanners and dependency checks do not depend on model size.

## What still needs network inside your network

- Container images: pull them into an internal registry and set
  `[sandbox.images]` and `sandbox.egress_proxy_image` to it.
- Dependency checks look packages up in the configured registries; point
  `security.registry_urls` at your mirrors' APIs, or the lookups are skipped
  and the report says so.
