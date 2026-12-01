// Shapes of what the proofgate CLI (`--json`) and server API return.

export interface RunSummary {
  id: string;
  status: string;
  createdAt: string;
}

export interface StepInfo {
  kind: string;
  status: string;
  attempts: number;
  error: string | null;
}

export interface RunDetail {
  id: string;
  status: string;
  repo: string;
  baseRef: string;
  steps: StepInfo[];
  costUsd: number;
}

export interface OpenQuestion {
  id: string;
  question: string;
  answer: string | null;
}

export interface Requirement {
  id: string;
  title: string;
  titleBn: string | null;
  statement: string;
  priority: string;
  criteria: { given: string; when: string; then: string }[];
  openQuestions: OpenQuestion[];
}

export interface SpecView {
  runId: string;
  bilingual: boolean;
  requirements: Requirement[];
  nonGoals: string[];
  contradictions: string[];
  /** Suspected prompt-injection text found in the documents; shown, never acted on. */
  flags: string[];
  markdown: string;
}

export interface Finding {
  id: string;
  tier: "PROVEN" | "AGREED";
  path: string;
  line: number;
  claim: string;
}

export interface ReportView {
  markdown: string;
  ready: boolean;
  blocking: string[];
  findings: Finding[];
}

export interface ProofResult {
  finding: string;
  head: string;
  base: string;
}
