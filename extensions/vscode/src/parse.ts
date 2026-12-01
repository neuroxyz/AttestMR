// Defensive parsing of CLI and server output. Everything here is data from
// another process (and partly from models or documents), so nothing is
// trusted to have the right shape.

import type { Finding, ProofResult, ReportView, Requirement, RunDetail, RunSummary, SpecView, StepInfo } from "./types";

export class ParseError extends Error {
  override name = "ParseError";
}

type Obj = Record<string, unknown>;

function obj(v: unknown, what: string): Obj {
  if (typeof v !== "object" || v === null || Array.isArray(v)) {
    throw new ParseError(`${what}: expected an object`);
  }
  return v as Obj;
}

function arr(v: unknown, what: string): unknown[] {
  if (v === undefined || v === null) {
    return [];
  }
  if (!Array.isArray(v)) {
    throw new ParseError(`${what}: expected a list`);
  }
  return v;
}

function str(v: unknown, what: string): string {
  if (typeof v !== "string") {
    throw new ParseError(`${what}: expected text`);
  }
  return v;
}

function optStr(v: unknown): string | null {
  return typeof v === "string" ? v : null;
}

function num(v: unknown, fallback = 0): number {
  return typeof v === "number" && Number.isFinite(v) ? v : fallback;
}

export function json(text: string, what: string): unknown {
  try {
    return JSON.parse(text) as unknown;
  } catch {
    throw new ParseError(`${what}: not JSON`);
  }
}

export function runList(v: unknown): RunSummary[] {
  return arr(v, "runs").map((r, i) => {
    const o = obj(r, `runs[${i}]`);
    return { id: str(o.id, "run id"), status: str(o.status, "run status"), createdAt: optStr(o.created_at) ?? "" };
  });
}

export function runDetail(v: unknown): RunDetail {
  const o = obj(v, "run");
  const steps: StepInfo[] = arr(o.steps, "steps").map((s, i) => {
    const so = obj(s, `steps[${i}]`);
    return { kind: str(so.kind, "step kind"), status: str(so.status, "step status"), attempts: num(so.attempts), error: optStr(so.error) };
  });
  const cost = o.cost === undefined ? {} : obj(o.cost, "cost");
  return {
    id: str(o.id, "run id"),
    status: str(o.status, "run status"),
    repo: optStr(o.repo) ?? "",
    baseRef: optStr(o.base_ref) ?? "",
    steps,
    costUsd: num(cost.total),
  };
}

export function spec(v: unknown, markdown: string): SpecView {
  const o = obj(v, "spec");
  const requirements: Requirement[] = arr(o.requirements, "requirements").map((r, i) => {
    const ro = obj(r, `requirements[${i}]`);
    return {
      id: str(ro.id, "requirement id"),
      title: str(ro.title_en, "requirement title"),
      titleBn: optStr(ro.title_bn),
      statement: optStr(ro.statement) ?? "",
      priority: optStr(ro.priority) ?? "",
      criteria: arr(ro.acceptance_criteria, "criteria").map((c, j) => {
        const co = obj(c, `criteria[${j}]`);
        return { given: optStr(co.given) ?? "", when: optStr(co.when) ?? "", then: optStr(co.then) ?? "" };
      }),
      openQuestions: arr(ro.open_questions, "open questions").map((q, j) => {
        const qo = obj(q, `open_questions[${j}]`);
        const answer = qo.answer === null || qo.answer === undefined ? null : obj(qo.answer, "answer");
        return { id: optStr(qo.id) ?? `Q${j + 1}`, question: optStr(qo.text) ?? "", answer: answer === null ? null : (optStr(answer.text) ?? "") };
      }),
    };
  });
  const describe = (x: unknown): string => (typeof x === "string" ? x : JSON.stringify(x));
  return {
    runId: optStr(o.run_id) ?? "",
    bilingual: o.bilingual === true,
    requirements,
    nonGoals: arr(o.non_goals, "non-goals").map(describe),
    contradictions: arr(o.contradictions, "contradictions").map((c) =>
      typeof c === "object" && c !== null && typeof (c as Obj).description === "string" ? ((c as Obj).description as string) : describe(c),
    ),
    flags: arr(o.flags, "flags").map((f) => {
      if (typeof f !== "object" || f === null) {
        return describe(f);
      }
      const fo = f as Obj;
      return `${optStr(fo.document) ?? "?"} (${optStr(fo.kind) ?? "flag"}): “${optStr(fo.excerpt) ?? ""}” — ${optStr(fo.reason) ?? ""}`;
    }),
    markdown,
  };
}

function finding(v: unknown, i: number): Finding | null {
  const o = obj(v, `findings[${i}]`);
  const tier = o.tier;
  if (tier !== "PROVEN" && tier !== "AGREED") {
    return null;
  }
  return { id: str(o.id, "finding id"), tier, path: str(o.path, "finding path"), line: Math.max(1, num(o.line, 1)), claim: optStr(o.claim) ?? "" };
}

export function report(v: unknown): ReportView {
  const o = obj(v, "report");
  return {
    markdown: optStr(o.markdown) ?? "",
    ready: o.ready === true,
    blocking: arr(o.blocking, "blocking").map((b) => (typeof b === "string" ? b : JSON.stringify(b))),
    findings: arr(o.findings, "findings")
      .map(finding)
      .filter((f): f is Finding => f !== null),
  };
}

export function proof(v: unknown): ProofResult {
  const o = obj(v, "proof result");
  const outcome = (x: unknown): string => (typeof x === "string" ? x : JSON.stringify(x));
  return { finding: str(o.finding, "finding"), head: outcome(o.head), base: outcome(o.base) };
}

/** The run id printed by `proofgate ingest --json`. */
export function ingested(v: unknown): string {
  return str(obj(v, "ingest").run, "run id");
}
