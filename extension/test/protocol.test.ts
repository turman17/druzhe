import { describe, expect, it } from "vitest";
import fixtures from "./fixtures/relay.json";
import { encodeMsg, parseMsg } from "../src/protocol";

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
});
