// Two ways to reach ProofGate: the CLI on this machine, or a team server.
// The extension holds no pipeline logic; it only calls one of these.

import * as parse from "./parse";
import type { ProofResult, ReportView, RunDetail, RunSummary, SpecView } from "./types";

export interface Backend {
  readonly mode: "local" | "team";
  listRuns(): Promise<RunSummary[]>;
  run(id: string): Promise<RunDetail>;
  spec(id: string): Promise<SpecView>;
  report(id: string): Promise<ReportView>;
  approve(id: string): Promise<string>;
  answer(id: string, requirement: string, question: string, text: string): Promise<string>;
  ingest(files: string[], lang: string): Promise<string>;
  runProof(id: string, finding: string): Promise<ProofResult>;
}

export class BackendError extends Error {
  override name = "BackendError";
}

export interface ExecResult {
  code: number;
  stdout: string;
  stderr: string;
}

/** Runs a program without a shell, so arguments are never interpreted. */
export type Exec = (file: string, args: string[], cwd: string) => Promise<ExecResult>;

const RUN_ID = /^[0-9a-fA-F-]{8,64}$/;
const REQ_ID = /^REQ-\d{3,}$/;
const Q_ID = /^Q\d+$/;
const FINDING_ID = /^[A-Za-z0-9._-]{1,64}$/;

function check(value: string, pattern: RegExp, what: string): string {
  if (!pattern.test(value)) {
    throw new BackendError(`invalid ${what}: ${value.slice(0, 80)}`);
  }
  return value;
}

export class CliBackend implements Backend {
  readonly mode = "local";

  constructor(
    private readonly exec: Exec,
    private readonly cli: string,
    private readonly cwd: string,
    private readonly config: string,
  ) {}

  private async call(args: string[]): Promise<string> {
    const r = await this.exec(this.cli, ["--config", this.config, ...args], this.cwd);
    if (r.code !== 0) {
      const msg = r.stderr.trim().split("\n").slice(-3).join("\n") || `exit code ${r.code}`;
      throw new BackendError(`proofgate ${args[0] ?? ""}: ${msg}`);
    }
    return r.stdout;
  }

  async listRuns(): Promise<RunSummary[]> {
    return parse.runList(parse.json(await this.call(["run", "list", "--json"]), "run list"));
  }

  async run(id: string): Promise<RunDetail> {
    return parse.runDetail(parse.json(await this.call(["run", "status", check(id, RUN_ID, "run id"), "--json"]), "run status"));
  }

  async spec(id: string): Promise<SpecView> {
    check(id, RUN_ID, "run id");
    const [specJson, markdown] = await Promise.all([this.call(["spec", "show", id, "--json"]), this.call(["spec", "show", id])]);
    return parse.spec(parse.json(specJson, "spec"), markdown);
  }

  async report(id: string): Promise<ReportView> {
    return parse.report(parse.json(await this.call(["report", check(id, RUN_ID, "run id"), "--json"]), "report"));
  }

  async approve(id: string): Promise<string> {
    // The approver is the git user, recorded by the CLI as for `proofgate spec approve`.
    return (await this.call(["spec", "approve", check(id, RUN_ID, "run id")])).trim();
  }

  async answer(id: string, requirement: string, question: string, text: string): Promise<string> {
    if (text.trim() === "") {
      throw new BackendError("the answer is empty");
    }
    const args = ["spec", "answer", check(id, RUN_ID, "run id"), check(requirement, REQ_ID, "requirement"), "--question", check(question, Q_ID, "question"), "--", text];
    return (await this.call(args)).trim();
  }

  async ingest(files: string[], lang: string): Promise<string> {
    if (files.length === 0) {
      throw new BackendError("no documents selected");
    }
    if (!["auto", "en", "bn"].includes(lang)) {
      throw new BackendError(`unknown language ${lang}`);
    }
    return parse.ingested(parse.json(await this.call(["ingest", "--json", "--lang", lang, "--repo", this.cwd, "--", ...files]), "ingest"));
  }

  async runProof(id: string, finding: string): Promise<ProofResult> {
    const out = await this.call(["proof", "run", check(id, RUN_ID, "run id"), check(finding, FINDING_ID, "finding id")]);
    return parse.proof(parse.json(out, "proof"));
  }
}

export type Fetch = (url: string, init: { headers: Record<string, string> }) => Promise<{ ok: boolean; status: number; text(): Promise<string> }>;

export class ServerBackend implements Backend {
  readonly mode = "team";

  constructor(
    private readonly base: string,
    private readonly token: string | undefined,
    private readonly fetchFn: Fetch,
    /** Actions the server does not offer go through the CLI when one is available. */
    private readonly local: Backend | undefined,
  ) {}

  private async get(path: string): Promise<unknown> {
    if (this.token === undefined || this.token === "") {
      throw new BackendError("no server token; run “ProofGate: Set server token”");
    }
    const url = `${this.base.replace(/\/+$/, "")}${path}`;
    const r = await this.fetchFn(url, { headers: { authorization: `Bearer ${this.token}`, accept: "application/json" } });
    const body = await r.text();
    if (!r.ok) {
      let msg = `HTTP ${r.status}`;
      try {
        const o = JSON.parse(body) as { status?: unknown };
        if (typeof o.status === "string") {
          msg = `${msg}: ${o.status}`;
        }
      } catch {
        // Keep the status line only; error bodies are not shown raw.
      }
      throw new BackendError(msg);
    }
    return parse.json(body, path);
  }

  async listRuns(): Promise<RunSummary[]> {
    return parse.runList(await this.get("/api/runs"));
  }

  async run(id: string): Promise<RunDetail> {
    return parse.runDetail(await this.get(`/api/runs/${encodeURIComponent(check(id, RUN_ID, "run id"))}`));
  }

  async spec(id: string): Promise<SpecView> {
    const o = (await this.get(`/api/runs/${encodeURIComponent(check(id, RUN_ID, "run id"))}/spec`)) as { spec?: unknown; markdown?: unknown };
    return parse.spec(o.spec, typeof o.markdown === "string" ? o.markdown : "");
  }

  async report(id: string): Promise<ReportView> {
    return parse.report(await this.get(`/api/runs/${encodeURIComponent(check(id, RUN_ID, "run id"))}/report`));
  }

  private viaCli(what: string): Backend {
    if (this.local === undefined) {
      throw new BackendError(`${what} needs the proofgate CLI here, or a /proofgate comment on the merge request`);
    }
    return this.local;
  }

  async approve(id: string): Promise<string> {
    return this.viaCli("approving a spec").approve(id);
  }

  async answer(id: string, requirement: string, question: string, text: string): Promise<string> {
    return this.viaCli("answering a question").answer(id, requirement, question, text);
  }

  async ingest(files: string[], lang: string): Promise<string> {
    return this.viaCli("starting a run").ingest(files, lang);
  }

  async runProof(id: string, finding: string): Promise<ProofResult> {
    return this.viaCli("running a proof").runProof(id, finding);
  }
}
