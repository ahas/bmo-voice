import { describe, expect, test } from "bun:test";

import { quietRoute } from "../app/domain/quiet-sound";

import type { BrowserTraits } from "../app/domain/quiet-sound";

function chrome(platform: string, chromium: string, android = "16.0.0"): BrowserTraits {
  return {
    userAgentData: { platform, brands: [{ brand: "Chromium", version: chromium }], getHighEntropyValues: async () => ({ platformVersion: android }) }
  };
}

const safari: BrowserTraits = { audioSession: { type: "auto" } };

describe("the way a briefing sounds", () => {
  test.each([
    ["Chromium 135 on Android", chrome("Android", "135"), true, "captured"],
    ["an older Chromium on Android", chrome("Android", "133"), true, "plain"],
    ["Android with no capture of an element", chrome("Android", "145"), false, "plain"],
    ["a desktop Chromium", chrome("Linux", "145"), true, "plain"],
    ["a browser with an audio session", safari, false, "session"],
    ["any other browser", {}, true, "plain"]
  ])("is chosen in %s", (_, browser, captures, kind) => {
    expect<string>(quietRoute(browser, captures).kind).toBe(kind);
  });

  test.each([
    ["17.0.0", true],
    ["16.0.0", false],
    ["", true]
  ])("on Android %p hands over to the element as the page hides: %p", async (android, hands) => {
    const route = quietRoute(chrome("Android", "145", android), true);

    if (route.kind !== "captured") throw new Error(route.kind);

    // Not yet known, it hands over.
    expect(route.handsOver()).toBe(true);
    await Promise.resolve();
    expect(route.handsOver()).toBe(hands);
  });
});
