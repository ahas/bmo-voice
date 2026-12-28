// How a briefing's element sounds without taking the phone from another app's sound (docs/briefing-player.md,
// 「Beside another app's sound」): through a copy of a muted element, under a transient audio session, or as the
// element sounds by itself.

import { TAP_FFT, tapOf } from "bmo-ui/app/domain/sound-tap";

import { phoneDeps, phoneSound } from "./phone-sound";

import type { Tap } from "bmo-ui/app/domain/sound-tap";
import type { PhoneDeps, PhoneSound } from "./phone-sound";

/** What of the browser the way is chosen by; the types of the page's `navigator` leave both out. */
export interface BrowserTraits {
  userAgentData?: {
    platform: string;
    brands: { brand: string; version: string }[];
    getHighEntropyValues: (hints: string[]) => Promise<{ platformVersion?: string }>;
  };
  audioSession?: { type: string };
}

export type QuietRoute =
  // `handsOver` says whether the system silences the copy's sound once the page is hidden.
  | { kind: "captured"; handsOver: () => boolean }
  | { kind: "session"; session: { type: string } }
  | { kind: "plain" };

export interface WayDeps {
  // Whether a live talk is on in this tab.
  talking: () => boolean;
  wait: (ms: number) => Promise<void>;
  // Told of a pause that stopped a start before the element began, which no element event tells.
  paused: () => void;
  // Told that a sound the phone holds still is not stuck.
  moved: () => void;
  // What keeps the request for the phone's sound.
  keeping?: (context: AudioContext) => PhoneDeps;
}

/** One way an element is heard; `elementSound` holds the element and asks its way for what differs. */
export interface BriefingWay {
  // Whether the briefing is silent, which the element's own `muted` does not say on every way.
  readonly muted: boolean;
  // Whether a play is on its way while the element has not started yet.
  readonly starting: boolean;
  mute: (silent: boolean) => void;
  play: () => Promise<void>;
  pause: () => void;
  levels: (into: Uint8Array<ArrayBuffer>) => boolean;
  // Asked before the element is loaded again, for the way it is heard from then on.
  reloaded: () => BriefingWay;
  release: () => void;
}

// The first Chromium whose capture of a muted element carries its sound.
const CAPTURING_CHROMIUM = 135;
// The first Android that silences sound no media service stands behind.
const SILENCING_ANDROID = 17;
// How long the page's audio context is given to run before the sound counts as refused.
export const CONTEXT_WAIT_MS = 1_000;
// How often a sound the phone paused tells that it is not stuck, and after how long it stands paused for good.
export const PHONE_BEAT_MS = 1_000;
export const PHONE_PAUSE_LIMIT_MS = 30_000;
// The time constant the phone's level is eased in by.
const LEVEL_EASE_S = 0.05;

export function quietRoute(
  browser: BrowserTraits = navigator as Navigator & BrowserTraits,
  captures: boolean = "captureStream" in HTMLMediaElement.prototype
): QuietRoute {
  const agent = browser.userAgentData;
  const chromium = Number(agent?.brands.find(({ brand }) => brand === "Chromium")?.version);

  if (agent?.platform === "Android" && chromium >= CAPTURING_CHROMIUM && captures) {
    let android = Number.NaN;

    // Read ahead, as a page going hidden cannot wait for it. An Android not yet known counts as a silencing one.
    void agent.getHighEntropyValues(["platformVersion"]).then(
      ({ platformVersion }) => (android = Number.parseInt(platformVersion ?? "", 10)),
      () => undefined
    );

    return { kind: "captured", handsOver: () => !(android < SILENCING_ANDROID) };
  }

  return browser.audioSession === undefined ? { kind: "plain" } : { kind: "session", session: browser.audioSession };
}

/** The way of a route for an element that has no source yet. */
export function briefingWay(element: HTMLAudioElement, route: QuietRoute, deps: WayDeps): BriefingWay {
  if (route.kind === "captured") return capturedWay(element, route.handsOver, deps);
  if (route.kind === "session") return sessionWay(element, route.session, deps);

  return plainWay(element);
}

// The element sounds by itself. The tap is taken the first time the sound is read while it is heard, since the copy of
// a sound that has not started carries nothing to read, and a silent one is never tapped.
function plainWay(element: HTMLAudioElement): BriefingWay {
  let tap: Tap | null = null;
  let tapped = false;

  function untap(): void {
    tap?.release();
    tap = null;
    tapped = false;
  }

  const way: BriefingWay = {
    get muted() {
      return element.muted;
    },
    starting: false,
    mute: (silent) => void (element.muted = silent),
    play: () => element.play(),
    pause: () => element.pause(),
    levels: (into) => {
      if (element.muted) return false;

      if (!tapped) {
        tapped = true;
        tap = tapOf(element);
      }

      return tap?.levels(into) ?? false;
    },
    reloaded: () => {
      untap();

      return way;
    },
    release: untap
  };

  return way;
}

// The element stays muted, so the phone sees no sound of it to stop another app's for, and a copy of its output sounds
// through an audio context of its own, lowered and paused as the phone asks.
function capturedWay(element: HTMLAudioElement, handsOver: () => boolean, { wait, paused, moved, keeping = phoneDeps }: WayDeps): BriefingWay {
  const listening = new AbortController();
  const options = { signal: listening.signal };
  let silent = false;
  // Handed over, the element sounds by itself and the copy is only read.
  let handed = false;
  // The start waiting for the context, or for the phone that paused the sound; a pause takes it back.
  let pending: { phone: boolean } | null = null;
  let audio: { context: AudioContext; analyser: AnalyserNode; gain: GainNode; phone: PhoneSound } | null = null;
  let copy: { stream: MediaStream; track: MediaStreamTrack; source: MediaStreamAudioSourceNode } | null = null;

  element.muted = true;

  function run(): { context: AudioContext; resumed: Promise<void> } {
    if (audio === null) {
      const context = new AudioContext();
      const analyser = context.createAnalyser();

      analyser.fftSize = TAP_FFT;
      analyser.smoothingTimeConstant = 0.7;

      const gain = context.createGain();
      const phone = phoneSound({ level: (level) => gain.gain.setTargetAtTime(level, context.currentTime, LEVEL_EASE_S), paused: () => void giveWay(), resumed: goOn }, keeping(context));

      analyser.connect(gain);
      audio = { context, analyser, gain, phone };
    }

    return { context: audio.context, resumed: audio.context.resume().catch(() => undefined) };
  }

  function uncopy(): void {
    copy?.source.disconnect();
    for (const track of copy?.stream.getTracks() ?? []) track.stop();
    copy = null;
  }

  // A browser keeps one capture of an element, so another is taken only once this one's track has ended, as at the
  // sound's end.
  function capture(): void {
    if (audio === null || element.readyState < HTMLMediaElement.HAVE_METADATA || copy?.track.readyState === "live") return;

    uncopy();

    const stream = (element as HTMLAudioElement & { captureStream: () => MediaStream }).captureStream();
    const [track] = stream.getAudioTracks();

    if (track === undefined) return;

    const source = audio.context.createMediaStreamSource(stream);

    source.connect(audio.analyser);
    copy = { stream, track, source };
  }

  function output(): void {
    audio?.gain.disconnect();
    if (!silent && !handed) audio?.gain.connect(audio.context.destination);
  }

  // Held while the copy is heard, so that other sound is lowered meanwhile.
  function hold(): void {
    if (!silent && !handed && !element.paused) audio?.phone.hold();
  }

  function letGo(): void {
    audio?.phone.letGo();
  }

  // Takes back a wait for the phone, and says whether one stood.
  function stopWaiting(): boolean {
    if (pending?.phone !== true) return false;

    pending = null;
    letGo();

    return true;
  }

  // The element stands still while the phone holds it, and still counts as starting; the context runs on.
  async function giveWay(): Promise<void> {
    if (pending !== null || element.paused) return;

    const mine = { phone: true };

    pending = mine;
    element.pause();

    for (let waited = 0; waited < PHONE_PAUSE_LIMIT_MS; waited += PHONE_BEAT_MS) {
      moved();
      await wait(PHONE_BEAT_MS);

      if (pending !== mine) return;
    }

    standPaused();
  }

  function standPaused(): void {
    pending = null;
    letGo();
    void audio?.context.suspend();
    paused();
  }

  function goOn(): void {
    if (pending?.phone !== true) return;

    pending = null;
    if (mustHandOver()) handOver();
    element.play().catch(() => {
      if (!listening.signal.aborted && element.paused) standPaused();
    });
  }

  function mustHandOver(): boolean {
    return !silent && !handed && document.visibilityState === "hidden" && handsOver();
  }

  function handOver(): void {
    letGo();
    handed = true;
    element.muted = false;
    output();
  }

  async function startOnceRunning(context: AudioContext, resumed: Promise<void>): Promise<void> {
    const mine = { phone: false };

    pending = mine;
    await Promise.race([resumed, wait(CONTEXT_WAIT_MS)]);

    if (pending !== mine) throw new DOMException("paused before it began", "AbortError");

    pending = null;

    if (!silent && !handed && context.state !== "running") throw new DOMException("the page's audio does not run", "NotAllowedError");

    capture();
    output();
    await element.play();
  }

  // Unmuted as it plays, with no press to start the context by: where it does not run, the sound stands paused.
  async function soundOn(): Promise<void> {
    const { context, resumed } = run();

    capture();
    output();
    hold();
    await Promise.race([resumed, wait(CONTEXT_WAIT_MS)]);

    if (!listening.signal.aborted && !silent && !handed && context.state !== "running") element.pause();
  }

  function release(): void {
    pending = null;
    listening.abort();
    uncopy();
    audio?.phone.close();
    void audio?.context.close();
    audio = null;
  }

  element.addEventListener("loadedmetadata", capture, options);
  element.addEventListener("playing", () => {
    // Played again from outside, as by a media key, while the phone held it.
    stopWaiting();
    capture();
    void audio?.context.resume().catch(() => undefined);
    hold();
  }, options);
  // The pause an end makes would cut the sound's tail off.
  element.addEventListener("pause", () => {
    if (!element.paused || element.ended || pending !== null) return;

    letGo();
    void audio?.context.suspend();
  }, options);
  element.addEventListener("ended", letGo, options);
  element.addEventListener("error", letGo, options);
  // Another player of the page started while the phone held this one, which its going on would talk over.
  document.addEventListener("play", ({ target }) => {
    if (pending?.phone === true && target !== element && (target as Element).matches("[data-player]")) standPaused();
  }, { ...options, capture: true });
  document.addEventListener("visibilitychange", () => {
    // One the phone holds is handed over as it goes on.
    if ((pending === null ? !element.paused : !pending.phone) && mustHandOver()) handOver();
  }, options);

  return {
    get muted() {
      return silent;
    },
    get starting() {
      return pending !== null;
    },
    mute: (next) => {
      silent = next;

      // Silent, it plays on beside whatever the phone made way for.
      if (next && stopWaiting()) void element.play().catch(() => undefined);

      if (handed) {
        element.muted = next;

        return;
      }

      output();

      if (next) letGo();
      if (next || element.paused) return;

      if (mustHandOver()) handOver();
      else void soundOn();
    },
    // The context is asked to run within the press that asks, and the element is started only once it does: a muted
    // element starts anywhere, and would tell of playing a sound nobody hears.
    play: () => {
      stopWaiting();
      if (mustHandOver()) handOver();

      if (handed) {
        void audio?.context.resume().catch(() => undefined);

        return element.play();
      }

      if (silent) return element.play();

      const { context, resumed } = run();

      if (context.state !== "running") return startOnceRunning(context, resumed);

      capture();
      output();

      return element.play();
    },
    pause: () => {
      if (pending !== null) {
        pending = null;
        queueMicrotask(() => {
          if (!listening.signal.aborted) paused();
        });
      }

      element.pause();
      letGo();
      if (!element.ended) void audio?.context.suspend();
    },
    levels: (into) => {
      if (silent || audio?.context.state !== "running") return false;

      audio.analyser.getByteFrequencyData(into);

      return true;
    },
    // A copy of an element loaded again carries no sound.
    reloaded: () => {
      release();
      element.muted = silent;

      return plainWay(element);
    },
    release
  };
}

// The element sounds under an audio session that mixes with other apps' sound, held only while a briefing is heard on
// a page in sight: a live talk's session is left as it is, and so is a hidden page's.
function sessionWay(element: HTMLAudioElement, session: { type: string }, { talking }: WayDeps): BriefingWay {
  const plain = plainWay(element);
  const listening = new AbortController();
  const options = { signal: listening.signal };
  let claimed = false;

  function claim(): void {
    if (plain.muted || talking() || document.visibilityState !== "visible") return;

    session.type = "transient";
    claimed = true;
  }

  function giveBack(): void {
    if (claimed && session.type === "transient") session.type = "auto";
    claimed = false;
  }

  // Told a moment after the pause, by when it may play again.
  element.addEventListener("pause", () => {
    if (element.paused) giveBack();
  }, options);
  element.addEventListener("ended", giveBack, options);
  element.addEventListener("error", giveBack, options);
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "hidden") giveBack();
  }, options);

  const way: BriefingWay = {
    get muted() {
      return plain.muted;
    },
    starting: false,
    mute: (silent) => {
      plain.mute(silent);

      if (silent || talking()) giveBack();
      else if (!element.paused) claim();
    },
    play: () => {
      claim();

      return plain.play().catch((error: unknown) => {
        if (element.paused) giveBack();

        throw error;
      });
    },
    pause: () => {
      plain.pause();
      giveBack();
    },
    levels: plain.levels,
    reloaded: () => {
      plain.reloaded();

      return way;
    },
    release: () => {
      listening.abort();
      giveBack();
      plain.release();
    }
  };

  return way;
}
