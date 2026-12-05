import { describe, expect, it } from "vitest";
import fixtures from "./fixtures/relay.json";
import { encodeMsg, parseMsg, parseObj } from "../src/protocol";

// Fixtures are copied from the serde round-trip tests in crates/core/src/relay.rs.
describe("protocol", () => {
  it.each(fixtures.map((f) => [f.type, f]))("round-trips %s like core", (_t, wire) => {
    const msg = parseMsg(JSON.stringify(wire));
    expect(JSON.parse(encodeMsg(msg))).toEqual(wire);
  });

  it("defaults cdp params to null", () => {
    expect(parseMsg('{"type":"cdp","id":3,"method":"Page.enable"}')).toEqual({
      type: "cdp",
      id: 3,
      method: "Page.enable",
      params: null,
    });
  });

  it("rejects an unknown type", () => {
    expect(() => parseMsg('{"type":"bogus"}')).toThrow();
  });

  it("rejects a missing required field", () => {
    expect(() => parseMsg('{"type":"attach"}')).toThrow();
  });

  it("parses an already-decoded object, as native messaging delivers it", () => {
    expect(parseObj({ type: "host_status", daemon: true })).toEqual({ type: "host_status", daemon: true });
    expect(() => parseObj("text")).toThrow();
    expect(() => parseObj({ type: "host_status", daemon: "yes" })).toThrow();
  });

  it.each(["challenge", "auth", "pair", "paired"])("no longer knows the pairing message %s", (type) => {
    expect(() => parseObj({ type, nonce: "n", proof: "p", code: "1", token: "t" })).toThrow();
  });

  it("parses file access and a notice's fix", () => {
    expect(parseObj({ type: "hello", ext_version: "0.4.0", file_access: true })).toEqual({ type: "hello", ext_version: "0.4.0", file_access: true });
    expect(parseObj({ type: "file_access", allowed: false })).toEqual({ type: "file_access", allowed: false });
    expect(parseObj({ type: "attention_fix", id: 3 })).toEqual({ type: "attention_fix", id: 3 });
    expect(parseObj({ type: "attention_decline", id: 3 })).toEqual({ type: "attention_decline", id: 3 });
    expect(() => parseObj({ type: "file_access", allowed: "yes" })).toThrow();
  });

  it("drops a hello nonce", () => {
    expect(parseObj({ type: "hello", nonce: "n", ext_version: "0.2.0" })).toEqual({ type: "hello", ext_version: "0.2.0" });
  });
});
