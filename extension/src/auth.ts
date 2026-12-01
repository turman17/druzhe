// Challenge-response with the paired token; mirror of crates/relay/src/auth.rs. The token
// never goes on the wire after pairing: each side MACs the other's fresh nonce.

export type Role = "daemon" | "extension";

function hex(bytes: Uint8Array): string {
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

/** Hex HMAC-SHA256 under `token` of `"bagent-relay <role>\n<theirs>\n<mine>"`. */
export async function proof(token: string, role: Role, theirs: string, mine: string): Promise<string> {
  const enc = new TextEncoder();
  const key = await crypto.subtle.importKey("raw", enc.encode(token), { name: "HMAC", hash: "SHA-256" }, false, [
    "sign",
  ]);
  const mac = await crypto.subtle.sign("HMAC", key, enc.encode(`bagent-relay ${role}\n${theirs}\n${mine}`));
  return hex(new Uint8Array(mac));
}

/** 32 random bytes, hex encoded. */
export function newNonce(): string {
  return hex(crypto.getRandomValues(new Uint8Array(32)));
}

/** Compares without an early exit on the first differing character. */
export function ctEq(a: string, b: string): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return diff === 0;
}
