/** Versioned JSON contract exposed by the worker-safe WASM facade. */
export type FailureKind = "request" | "runtime" | "capability" | "limit" | "internal" | "version";

export interface Limits {
  sourceBytes: number;
  diagnostics: number;
  instructions: number;
  callDepth: number;
  heapBytes: number;
  outputBytes: number;
  outputEvents: number;
  stackFrames: number;
}

export type TraceEventKind = "alloc" | "fieldWrite" | "call" | "return" | "throw" | "output";

/** Opt-in, read-only execution trace for `run`. Bounds can only be tightened. */
export interface TraceOptions {
  events?: number;
  bytes?: number;
  valueBytes?: number;
  kinds?: TraceEventKind[];
}

export interface Request {
  apiVersion: 1;
  source: string;
  virtualName: string;
  limits?: Limits;
  trace?: TraceOptions;
  /** Optional caller-supplied verified `.zpkg` graph; no browser network or storage is used. */
  packageGraph?: PackageGraph;
}

export interface PackageGraph {
  schemaVersion: 1;
  packages: PackageArtifactInput[];
  trustRoots: PackageTrustRoot[];
}

export interface PackageArtifactInput {
  package: string;
  version: string;
  /** Canonical standard-base64 encoding of the complete `.zpkg` bytes. */
  artifactBase64: string;
  signature: PackageSignature;
  lock: PackageLockBinding;
}

export interface PackageSignature {
  schemaVersion: 1;
  registryIdentity: string;
  package: string;
  version: string;
  artifactDigest: string;
  signingKeyId: string;
  signature: string;
}

export interface PackageLockBinding {
  registryIdentity: string;
  version: string;
  artifactDigest: string;
  signingKeyId: string;
}

export interface PackageTrustRoot {
  registryIdentity: string;
  /** Caller-provided trust evaluation time; the browser reads no clock. */
  verifiedAtUnix: number;
  keys: PackageTrustedKey[];
}

export interface PackageTrustedKey {
  keyId: string;
  publicKeyBase64: string;
  packagePrefixes: string[];
  validFromUnix: number;
  expiresAtUnix?: number | null;
  revokedAtUnix?: number | null;
}

export interface TraceEvent {
  seq: number;
  kind: TraceEventKind;
  object?: number;
  class?: string;
  field?: string;
  ty?: string;
  value?: string;
  valueTruncated?: boolean;
  callee?: string;
  receiver?: number;
  /** For `output` markers: index into `Response.output`. */
  outputIndex?: number;
}

export interface Trace {
  events: TraceEvent[];
  truncated: boolean;
  limits: { events: number; bytes: number; valueBytes: number };
}

export interface Response {
  apiVersion: 1;
  operation: string;
  compilerVersion: string;
  compilerRevision: string;
  limits: Limits;
  diagnostics: Array<{ code: string; severity: string; message: string; stage: string; file: string | null; start: number | null; end: number | null }>;
  diagnosticsTruncated: boolean;
  output: Array<{ text: string; truncated: boolean }>;
  completion: "completed" | null;
  failure: { kind: FailureKind; code: string; message: string; limit: string | null } | null;
  formattedSource?: string;
  /** Present only when the request enabled tracing. */
  trace?: Trace;
  /** Verified package identities and decorator origins supplied for this request. */
  packageProvenance?: PackageProvenance[];
}

export interface PackageProvenance {
  package: string;
  version: string;
  apiFingerprint: string;
  origins: Array<Record<string, unknown>>;
}

export interface BrowserApi {
  initialize(): void;
  check(request: string): string;
  run(request: string): string;
  format(request: string): string;
}
