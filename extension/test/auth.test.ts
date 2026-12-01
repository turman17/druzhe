import { describe, expect, it } from "vitest";
import { ctEq, newNonce, proof } from "../src/auth";

describe("auth", () => {
  it("matches the daemon's HMAC (shared vector in crates/relay/tests/relay.rs)", async () => {
    expect(await proof("tok", "daemon", "a", "b")).toBe(
      "7d26f42f6c451c2b603dd089593867bacb62aec4439a1cfbd823c8dec44c41ee",
    );
  });

  it("makes fresh hex nonces", () => {
    const a = newNonce();
    expect(a).toMatch(/^[0-9a-f]{64}$/);
    expect(newNonce()).not.toBe(a);
  });

  it("compares equal strings only", () => {
    expect(ctEq("abc", "abc")).toBe(true);
    expect(ctEq("abc", "abd")).toBe(false);
    expect(ctEq("abc", "ab")).toBe(false);
  });
});
