import { describe, expect, test } from "bun:test";

import { talksHere } from "../app/domain/live-talk-here";

import type { TalkBrowser } from "../app/domain/live-talk-here";

// The talks of a stand-in browser: the locks its talking pages hold, what they say over the channel, and the waits for a
// talk's end.
function talkingBrowser(held: LockInfo[] = []) {
  const waits = new Map<string, () => void>();
  let say: (said: unknown) => void = () => undefined;
  const browser: TalkBrowser = {
    locks: {
      query: async () => ({ held, pending: [] }),
      request: ((name: string, _options: LockOptions, granted: () => void) =>
        new Promise<void>((resolve) => {
          waits.set(name, () => {
            granted();
            resolve();
          });
        })) as LockManager["request"]
    },
    listen: (hear) => {
      say = hear;

      return () => (say = () => undefined);
    },
    waking: () => () => undefined
  };

  return { browser, announce: (lock: string) => say({ lock }), release: (lock: string) => waits.get(lock)!() };
}

describe("the rooms talked in here", () => {
  test("take a talk already on, and no page that waits for one to end", async () => {
    const stand = talkingBrowser([
      { name: "bmo-live-talk:42:a", mode: "exclusive" },
      { name: "bmo-live-talk:43:b", mode: "shared" },
      { name: "bmo-one-voice", mode: "exclusive" }
    ]);
    const begun: number[] = [];
    const talks = talksHere((chatId) => begun.push(chatId), stand.browser);

    await Promise.resolve();

    expect(begun).toEqual([42]);
    expect(talks.has(42)).toBe(true);
    expect(talks.has(43)).toBe(false);
  });

  test("take one announced, told once", () => {
    const stand = talkingBrowser();
    const begun: number[] = [];
    const talks = talksHere((chatId) => begun.push(chatId), stand.browser);

    stand.announce("bmo-live-talk:-42:a");
    stand.announce("bmo-live-talk:-42:a");

    expect(begun).toEqual([-42]);
    expect(talks.has(-42)).toBe(true);
  });

  test("keep a room until its last talk's lock is released", () => {
    const stand = talkingBrowser();
    const talks = talksHere(() => undefined, stand.browser);

    stand.announce("bmo-live-talk:42:a");
    stand.announce("bmo-live-talk:42:b");
    stand.release("bmo-live-talk:42:a");
    expect(talks.has(42)).toBe(true);

    stand.release("bmo-live-talk:42:b");
    expect(talks.has(42)).toBe(false);
  });
});
