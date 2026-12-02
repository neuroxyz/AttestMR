# Risk and routing

Every change gets a score from 0 to 100. The report shows each factor:

| Factor | Up to | Built from |
|---|---|---|
| `blast_radius` | 25 | Callers of the changed symbols (direct and transitive, from a tree-sitter symbol graph) and changed HTTP routes. |
| `sensitive_paths` | 25 | Changed files matching `[paths] sensitive` globs (auth, payments, migrations, ...). |
| `history` | 15 | How often the changed files appeared in past bug fixes, and how recently. |
| `change_shape` | 20 | Lines changed, top-level modules touched, schema migrations, and changes to dependency manifests or lockfiles. |
| `gate_findings` | 15 | Cheating and security findings from earlier steps. |

## Routing

`[[policy.routing]]` rules decide review depth. The rule used is the one
with the highest `min_score` at or below the score. The defaults:

| Route | From score | Reviewers | Judge | Mutation required | Approvers |
|---|---|---|---|---|---|
| low | 0 | 1 | no | no | — |
| medium | 30 | 2 | no | no | — |
| high | 70 | 2 | yes | yes | code owners |

Approvers can name users and groups. `"codeowners"` expands to the owners
of the changed files in `CODEOWNERS`.

## Incident memory

`attestmr memory index` indexes postmortems and bug-fix commits. Reviewers
see the closest matches for the changed symbols and files, and the report
lists them under "Related incidents".

Matching is by keywords (BM25) out of the box. Keywords miss an incident
that describes the same failure in other words: "customers billed twice"
shares nothing with a change to `resubmit_order`. Embeddings close that gap:

```toml
[providers.local]
kind = "openai_compatible"
preset = "ollama"            # or openai, gemini, vllm, ...
model = "unused"             # chat model; not needed for embeddings

[memory.embeddings]
provider = "local"
model = "nomic-embed-text"   # or text-embedding-3-small, ...
```

`attestmr memory index` then also embeds every document, and reviews rank
incidents by both searches (reciprocal-rank fusion). Only semantic matches
close to the best one are kept, because unrelated text still scores well
above zero with most embedding models. Indexing sends postmortem and commit
text to the embeddings endpoint, so point it at a local server if that text
must stay in-house. Registered secrets are redacted first. If the endpoint
is down during a review, the keyword matches are used alone.
