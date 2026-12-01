import { describe, expect, it } from "vitest";

import { BackendError, CliBackend, type Exec, ServerBackend } from "../../src/backend";

const RUN = "0f8b3a6e-1c2d-4e5f-8a9b-0c1d2e3f4a5b";

function fakeExec(outputs: Record<string, { code?: number; stdout?: string; stderr?: string }>): { exec: Exec; calls: string[][] } {
  const calls: string[][] = [];
  const exec: Exec = (file, args) => {
    calls.push([file, ...args]);
    const key = Object.keys(outputs).find((k) => args.join(" ").includes(k));
    const o = key === undefined ? { code: 2, stderr: "unexpected" } : outputs[key];
    return Promise.resolve({ code: o?.code ?? 0, stdout: o?.stdout ?? "", stderr: o?.stderr ?? "" });
  };
  return { exec, calls };
}

describe("CliBackend", () => {
  it("lists runs and reads reports through --json", async () => {
    const { exec, calls } = fakeExec({
      "run list --json": { stdout: JSON.stringify([{ id: RUN, status: "waiting_for_human", created_at: "2026-12-01" }]) },
      "report": {
        stdout: JSON.stringify({
          markdown: "# r",
          ready: false,
          blocking: ["1 proven review finding(s)"],
          findings: [
            { id: "RF-1", tier: "PROVEN", path: "src/a.py", line: 12, claim: "off by one", body: "x" },
            { id: "RF-9", tier: "SOLO_UNPROVEN", path: "src/a.py", line: 1, claim: "dropped", body: "x" },
          ],
        }),
      },
    });
    const b = new CliBackend(exec, "/bin/proofgate", "/repo", "/repo/proofgate.toml");
    expect(await b.listRuns()).toEqual([{ id: RUN, status: "waiting_for_human", createdAt: "2026-12-01" }]);
    const r = await b.report(RUN);
    expect(r.findings.map((f) => f.id)).toEqual(["RF-1"]);
    expect(r.blocking).toEqual(["1 proven review finding(s)"]);
    expect(calls[0]).toEqual(["/bin/proofgate", "--config", "/repo/proofgate.toml", "run", "list", "--json"]);
  });

  it("passes answers as one argument after --, never through a shell", async () => {
    const { exec, calls } = fakeExec({ "spec answer": { stdout: "REQ-004 updated\n" } });
    const b = new CliBackend(exec, "proofgate", "/repo", "c.toml");
    await b.answer(RUN, "REQ-004", "Q2", "; rm -rf / $(whoami) --as eve");
    expect(calls[0]?.slice(-2)).toEqual(["--", "; rm -rf / $(whoami) --as eve"]);
  });

  it("rejects ids that could smuggle options", async () => {
    const { exec, calls } = fakeExec({});
    const b = new CliBackend(exec, "proofgate", "/repo", "c.toml");
    await expect(b.report("--config=/etc/x")).rejects.toBeInstanceOf(BackendError);
    await expect(b.runProof(RUN, "../x y")).rejects.toBeInstanceOf(BackendError);
    await expect(b.answer(RUN, "REQ-1;", "Q1", "x")).rejects.toBeInstanceOf(BackendError);
    expect(calls).toEqual([]);
  });

  it("surfaces CLI failures with the end of stderr", async () => {
    const { exec } = fakeExec({ "spec approve": { code: 1, stderr: "Error: refused: spec has open questions" } });
    const b = new CliBackend(exec, "proofgate", "/repo", "c.toml");
    await expect(b.approve(RUN)).rejects.toThrow("refused: spec has open questions");
  });

  it("parses the ingest result", async () => {
    const { exec, calls } = fakeExec({ ingest: { stdout: JSON.stringify({ run: RUN, status: "waiting_for_human" }) } });
    const b = new CliBackend(exec, "proofgate", "/repo", "c.toml");
    expect(await b.ingest(["/docs/a.md", "-weird.md"], "bn")).toBe(RUN);
    expect(calls[0]).toContain("--");
    expect(calls[0]?.slice(-2)).toEqual(["/docs/a.md", "-weird.md"]);
  });
});

describe("ServerBackend", () => {
  it("sends the bearer token and parses runs", async () => {
    const seen: { url: string; auth: string | undefined }[] = [];
    const fetchFn = (url: string, init: { headers: Record<string, string> }) => {
      seen.push({ url, auth: init.headers.authorization });
      return Promise.resolve({ ok: true, status: 200, text: () => Promise.resolve(JSON.stringify([{ id: RUN, status: "completed", created_at: "x" }])) });
    };
    const b = new ServerBackend("https://pg.example/", "t0k", fetchFn, undefined);
    expect((await b.listRuns())[0]?.status).toBe("completed");
    expect(seen).toEqual([{ url: "https://pg.example/api/runs", auth: "Bearer t0k" }]);
  });

  it("needs a token, reports HTTP errors briefly, and sends writes to the CLI", async () => {
    const fetchFn = () => Promise.resolve({ ok: false, status: 401, text: () => Promise.resolve('{"status":"bad API token"}') });
    await expect(new ServerBackend("https://pg", undefined, fetchFn, undefined).listRuns()).rejects.toThrow("no server token");
    await expect(new ServerBackend("https://pg", "x", fetchFn, undefined).listRuns()).rejects.toThrow("HTTP 401: bad API token");
    await expect(new ServerBackend("https://pg", "x", fetchFn, undefined).approve(RUN)).rejects.toThrow("needs the proofgate CLI");
  });
});
