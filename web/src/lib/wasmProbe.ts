import type { SimInspectionJson } from "../types";

interface XrayWasmExports {
  memory: WebAssembly.Memory;
  xray_alloc: (len: number) => number;
  xray_free: (ptr: number, len: number) => void;
  xray_probe: (
    profileId: number,
    wsKb: number,
    stride: number,
    policyId: number,
    prefetchId: number,
    dependent: number,
  ) => number;
  xray_simulate_trace: (
    ptr: number,
    len: number,
    profileId: number,
    numCores: number,
  ) => number;
  xray_result_len: () => number;
}

let cachedExports: Promise<XrayWasmExports> | null = null;

async function loadXrayWasm(): Promise<XrayWasmExports> {
  if (!cachedExports) {
    cachedExports = (async () => {
      const resp = await fetch("/wasm/xray-core.wasm");
      if (!resp.ok) {
        throw new Error(`HTTP ${resp.status} loading xray-core.wasm`);
      }
      const bytes = await resp.arrayBuffer();
      const { instance } = await WebAssembly.instantiate(bytes, {});
      return instance.exports as unknown as XrayWasmExports;
    })().catch((err) => {
      cachedExports = null;
      throw err;
    });
  }
  return cachedExports;
}

function readResultJson(wasm: XrayWasmExports, ptr: number): SimInspectionJson {
  const len = wasm.xray_result_len();
  const view = new Uint8Array(wasm.memory.buffer, ptr, len);
  const parsed = JSON.parse(new TextDecoder().decode(view)) as SimInspectionJson & {
    error?: string;
  };
  if (parsed.error) {
    throw new Error(parsed.error);
  }
  return parsed;
}

export async function runWasmProbe(params: {
  profile: string;
  wsKb: number;
  stride: number;
  policy: string;
  prefetch: string;
  dependent: boolean;
}): Promise<SimInspectionJson> {
  const wasm = await loadXrayWasm();
  const profileId = params.profile === "x86_server_approx" ? 1 : 0;
  const policyId = params.policy === "lru" ? 1 : 0;
  const prefetchId =
    params.prefetch === "disabled"
      ? 0
      : params.prefetch === "next_line"
        ? 1
        : params.prefetch === "stride"
          ? 2
          : 3;

  const ptr = wasm.xray_probe(
    profileId,
    params.wsKb,
    params.stride,
    policyId,
    prefetchId,
    params.dependent ? 1 : 0,
  );
  return readResultJson(wasm, ptr);
}

export async function runWasmTraceFile(
  bytes: Uint8Array,
  profile: string,
  numCores = 1,
): Promise<SimInspectionJson> {
  const wasm = await loadXrayWasm();
  const inPtr = wasm.xray_alloc(bytes.length);
  try {
    new Uint8Array(wasm.memory.buffer, inPtr, bytes.length).set(bytes);
    const profileId = profile === "x86_server_approx" ? 1 : 0;
    const outPtr = wasm.xray_simulate_trace(inPtr, bytes.length, profileId, numCores);
    return readResultJson(wasm, outPtr);
  } finally {
    wasm.xray_free(inPtr, bytes.length);
  }
}
