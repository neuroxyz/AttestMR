# Getting started

## Install

Download a release from the project's releases page. Installers are
provided for Linux and macOS (shell) and for Windows (PowerShell), with
checksums and build provenance.

On Linux or macOS:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/neuroxyz/AttestMR/releases/latest/download/attestmr-cli-installer.sh | sh
```

You also need Docker or Podman: every agent, test, scanner and proof runs
in a container.

## Configure

```sh
attestmr init           # commented attestmr.toml in the current directory
attestmr seal keygen    # prints a key for ATTESTMR_SEAL_KEY
```

In `attestmr.toml`, give each role a provider:
- `coder`;
- `test_author`;
- `reviewer_a` and `reviewer_b` (different model families);
- `judge`;
- `triage`;
- `summary`.

API keys are read from the environment variables you name, never from the
file.

A provider with `preset = "gemini"`, `"deepseek"`, `"kimi"`, `"openai"`,
`"openrouter"`, `"ollama"`, `"vllm"` or `"lmstudio"` needs only a model id.
The preset fills in the endpoint, the key variable and the JSON mode. The
coding agent can use your own Claude subscription; see
[Worker adapters](workers.md).

## A first run

```sh
attestmr ingest docs/requirements/export.md --repo .
attestmr spec show <run>                       # read SPEC.md
attestmr spec answer <run> REQ-002 -- "CSV, comma-separated"
attestmr spec approve <run>
attestmr run resume <run>                      # hidden tests, coding, checks, review
attestmr report <run>                          # the merge request report
```

With a `[forge]` section, the last step pushes the branch and opens a draft
merge request instead. [CI](ci.md) runs the same commands from merge
request labels and comments.
