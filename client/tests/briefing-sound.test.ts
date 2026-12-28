import { GlobalRegistrator } from "@happy-dom/global-registrator";
import { afterAll, beforeAll, describe, expect, test } from "bun:test";

import { elementSound } from "../app/domain/briefing";

import type { BriefingSound } from "../app/domain/briefing";
import type { QuietRoute } from "../app/domain/quiet-sound";

beforeAll(() => GlobalRegistrator.register());
afterAll(() => GlobalRegistrator.unregister());

const unheard = { playing: () => undefined, paused: () => undefined, waits: () => undefined, gaveWay: () => undefined, ended: () => undefined, failed: () => undefined };

// The page's element with its place and its length in the test's hand; loading it forgets its place, as a browser does.
function soundAt(place: number, length: number) {
  const seen = { at: place, loads: 0 };
  // What the page told of it, and what the browser says of it.
  const told = { thaws: 0 };
  const says: { paused: boolean; ended: boolean; error: object | null } = { paused: true, ended: false, error: null };
  const sound = elementSound("/sound", { ...unheard, thawed: () => (told.thaws += 1) });
  const element = document.body.querySelector<HTMLAudioElement>("audio:last-of-type")!;

  Object.defineProperties(element, {
    currentTime: { get: () => seen.at, set: (to: number) => (seen.at = to) },
    duration: { get: () => length },
    paused: { get: () => says.paused },
    ended: { get: () => says.ended },
    error: { get: () => says.error },
    play: { value: async () => void (says.paused = false) },
    load: {
      value: () => {
        seen.at = 0;
        seen.loads += 1;
        says.error = null;
        says.paused = true;
      }
    }
  });

  return { sound, seen, told, says };
}

const thaw = () => document.dispatchEvent(new Event("resume"));
const comeBack = (persisted: boolean) => window.dispatchEvent(Object.assign(new Event("pageshow"), { persisted }));

describe("a briefing's sound in a page the browser froze", () => {
  test.each([
    ["thaws", thaw],
    ["comes back by the back button", () => comeBack(true)]
  ])("is loaded again at its place where its length was not known, once the page %s", (_, back) => {
    const { sound, seen } = soundAt(3.99, Infinity);

    back();

    expect(seen).toEqual({ at: 3.99, loads: 1 });
    sound.release();
  });

  test.each([
    ["its length is known", 3.99, 27, thaw],
    ["it had not begun", 0, Infinity, thaw],
    ["the page is only shown for the first time", 3.99, Infinity, () => comeBack(false)]
  ])("is left alone where %s", (_, place, length, back) => {
    const { sound, seen } = soundAt(place, length);

    back();

    expect(seen).toEqual({ at: place, loads: 0 });
    sound.release();
  });

  test.each([
    ["its length was not known, as loading it again pauses it", 3.99, Infinity, { paused: false }, 1],
    ["the browser left it paused", 3.99, 27, { paused: true }, 1],
    ["it plays on by itself", 3.99, 27, { paused: false }, 0],
    ["it had not begun", 0, Infinity, { paused: true }, 0],
    ["it had ended", 27, Infinity, { paused: true, ended: true }, 0]
  ])("is told to stand still or not where %s", (_, place, length, state, thaws) => {
    const { sound, told, says } = soundAt(place, length);

    Object.assign(says, state);
    thaw();

    expect(told.thaws).toBe(thaws);
    sound.release();
  });

  test("is loaded again at its place by a press after that failed, within the press, and only then", () => {
    const { sound, seen, says } = soundAt(3.99, Infinity);

    thaw();
    seen.at = 0;
    says.error = {};
    void sound.play();
    expect(seen).toEqual({ at: 3.99, loads: 2 });
    expect(says.paused).toBe(false);

    void sound.play();
    expect(seen.loads).toBe(2);
    sound.release();
  });

  test("is not loaded again once it was let go", () => {
    const { sound, seen } = soundAt(3.99, Infinity);

    sound.release();
    const { loads } = seen;
    thaw();

    expect(seen.loads).toBe(loads);
  });
});

// The page's audio, which runs when asked unless the test says the browser holds it back.
class PageAudio {
  static runs = true;
  static last: PageAudio | null = null;
  state = "suspended";
  destination = {};
  heard = false;

  constructor() {
    PageAudio.last = this;
  }

  resume(): Promise<void> {
    if (!PageAudio.runs) return new Promise(() => undefined);

    this.state = "running";

    return Promise.resolve();
  }

  suspend = async () => void (this.state = "suspended");
  close = async () => void (this.state = "closed");
  createMediaStreamSource = () => ({ connect: () => undefined, disconnect: () => undefined });
  createAnalyser = () => ({
    connect: () => (this.heard = true),
    disconnect: () => (this.heard = false),
    getByteFrequencyData: () => undefined
  });
}

function shownPage(state: "visible" | "hidden"): void {
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => state });
  document.dispatchEvent(new Event("visibilitychange"));
}

// A briefing's sound on a route of its own, with what it told and what became of its element.
function besideMusic(route: QuietRoute, talking: () => boolean = () => false) {
  PageAudio.runs = true;
  PageAudio.last = null;
  Object.assign(globalThis, { AudioContext: PageAudio });
  shownPage("visible");

  const told: string[] = [];
  const handlers = { ...unheard, playing: () => told.push("playing"), paused: () => told.push("paused") };
  const sound = elementSound("/sound", handlers, { route, talking, wait: async () => undefined });
  const element = [...document.body.querySelectorAll("audio")].at(-1)!;
  const says = { paused: true, starts: 0, error: null as object | null, length: 27 };
  const track = { readyState: "live", stop: () => undefined };

  Object.defineProperties(element, {
    paused: { get: () => says.paused },
    ended: { get: () => false },
    error: { get: () => says.error },
    duration: { get: () => says.length },
    readyState: { get: () => HTMLMediaElement.HAVE_METADATA },
    captureStream: { value: () => ({ getAudioTracks: () => [track], getTracks: () => [track] }) },
    play: {
      value: async () => {
        says.paused = false;
        says.starts += 1;
        element.dispatchEvent(new Event("playing"));
      }
    },
    pause: {
      value: () => {
        if (says.paused) return;

        says.paused = true;
        element.dispatchEvent(new Event("pause"));
      }
    },
    load: { value: () => void (says.paused = true) }
  });

  return { sound, element, says, told };
}

// Whether the phone hears the element itself, and whether it hears the copy.
const hears = (element: HTMLAudioElement) => ({ element: !element.muted, copy: PageAudio.last?.heard === true });

const captured = (silencing: boolean): QuietRoute => ({ kind: "captured", handsOver: () => silencing });

describe("a briefing's sound through a copy of its element", () => {
  test("leaves the element muted, and a muted device cuts the copy off and takes the player's mark", async () => {
    const { sound, element } = besideMusic(captured(true));

    await sound.play();
    expect(hears(element)).toEqual({ element: false, copy: true });

    sound.muted = true;
    expect(hears(element)).toEqual({ element: false, copy: false });
    expect(element.dataset.player).toBeUndefined();

    sound.muted = false;
    expect(hears(element)).toEqual({ element: false, copy: true });
    expect(element.dataset.player).toBe("");
    sound.release();
  });

  test("is refused, its element never started, where the page's audio does not run", async () => {
    const { sound, says, told } = besideMusic(captured(true));

    PageAudio.runs = false;

    await expect(sound.play()).rejects.toMatchObject({ name: "NotAllowedError" });
    expect(says.starts).toBe(0);
    expect(told).toEqual([]);
    sound.release();
  });

  test("starts silent on a muted device with no page audio", async () => {
    const { sound, says } = besideMusic(captured(true));

    PageAudio.runs = false;
    sound.muted = true;
    await sound.play();

    expect(says.starts).toBe(1);
    sound.release();
  });

  test("is paused, not started, by a pause that comes before the page's audio runs", async () => {
    const { sound, says, told } = besideMusic(captured(true));

    PageAudio.runs = false;
    const starting = sound.play();

    expect(sound.paused).toBe(false);
    sound.pause();

    await expect(starting).rejects.toMatchObject({ name: "AbortError" });
    expect(says.starts).toBe(0);
    expect(told).toEqual(["paused"]);
    sound.release();
  });

  test.each([
    ["is handed to the element where the system silences the copy", true, false, { element: true, copy: false }],
    ["goes on as the copy where the system lets it", false, false, { element: false, copy: true }],
    ["stays silent where the device muted it", true, true, { element: false, copy: false }]
  ])("%s once the page hides", async (_, silencing, muted, heard) => {
    const { sound, element } = besideMusic(captured(silencing));

    sound.muted = muted;
    await sound.play();
    shownPage("hidden");

    expect(hears(element)).toEqual(heard);
    sound.release();
  });

  test("starts on the element itself on a page already hidden", async () => {
    const { sound, element } = besideMusic(captured(true));

    shownPage("hidden");
    await sound.play();

    expect(hears(element)).toEqual({ element: true, copy: false });
    sound.release();
  });

  test("is heard from the element itself once loaded again", async () => {
    const { sound, element, says } = besideMusic(captured(true));

    await sound.play();
    says.error = {};
    says.paused = true;
    await sound.play();

    expect(element.muted).toBe(false);
    expect(PageAudio.last!.state).toBe("closed");
    sound.release();
  });
});

describe("a briefing's sound under an audio session", () => {
  function session(talking: () => boolean = () => false) {
    const set = { type: "auto" };

    return { set, ...besideMusic({ kind: "session", session: set }, talking) };
  }

  test.each([
    ["the page hides", () => shownPage("hidden")],
    ["it is paused", (sound: BriefingSound) => sound.pause()],
    ["the device mutes it", (sound: BriefingSound) => void (sound.muted = true)],
    ["it is let go", (sound: BriefingSound) => sound.release()],
    ["it ends", (_: BriefingSound, element: HTMLAudioElement) => void element.dispatchEvent(new Event("ended"))]
  ])("mixes with other sound as it plays, and no longer once %s", async (_, end) => {
    const { sound, element, set } = session();

    await sound.play();
    expect(set.type).toBe("transient");

    end(sound, element);
    expect(set.type).toBe("auto");
    sound.release();
  });

  test("gives the session back as a live talk begins, and leaves it alone during one", async () => {
    let talk = false;
    const { sound, set } = session(() => talk);

    await sound.play();
    talk = true;
    // As the desk tells each briefing of a talk beginning, one it does not silence too.
    sound.muted = false;
    expect(set.type).toBe("auto");

    sound.pause();
    await sound.play();
    expect(set.type).toBe("auto");
    sound.release();
  });
});
