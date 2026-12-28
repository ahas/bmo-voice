// The rooms this browser holds a live talk in (docs/briefing-player.md, 「A live talk」). A talking page holds a Web Lock
// named after its room until the talk is off, and says the name over a channel once it has it.

const CHANNEL = "bmo-live-talk";
const LOCK_NAME = /^bmo-live-talk:(-?\d+):.+$/;

export interface TalkBrowser {
  locks: Pick<LockManager, "query" | "request">;
  /** Calls back with what other pages say over the channel; returns what stops it. */
  listen: (hear: (said: unknown) => void) => () => void;
  /** Calls back as the page runs again after a freeze or the back button; returns what stops it. */
  waking: (woke: () => void) => () => void;
}

export interface TalksHere {
  has: (chatId: number) => boolean;
  close: () => void;
}

function talkBrowser(): TalkBrowser | null {
  if (!("locks" in navigator) || typeof BroadcastChannel === "undefined") return null;

  return {
    locks: navigator.locks,
    listen: (hear) => {
      const channel = new BroadcastChannel(CHANNEL);

      channel.onmessage = (message: MessageEvent<unknown>) => hear(message.data);

      return () => channel.close();
    },
    waking: (woke) => {
      const listening = new AbortController();
      const options = { signal: listening.signal };

      document.addEventListener("resume", woke, options);
      window.addEventListener("pageshow", (event) => {
        if (event.persisted) woke();
      }, options);

      return () => listening.abort();
    }
  };
}

/** `begins` is told each talk once, as it is found. */
export function talksHere(begins: (chatId: number) => void, browser: TalkBrowser | null = talkBrowser()): TalksHere {
  if (browser === null) return { has: () => false, close: () => undefined };

  const { locks } = browser;
  // The room of each talk, by its lock's name: a room may for a moment have two.
  const talks = new Map<string, number>();
  const closing = new AbortController();

  function follow(name: unknown): void {
    if (closing.signal.aborted || typeof name !== "string" || talks.has(name)) return;

    const room = LOCK_NAME.exec(name)?.[1];

    if (room === undefined) return;

    const over = (): void => void talks.delete(name);

    talks.set(name, Number(room));
    // Granted beside no exclusive holder, so the talk is over.
    locks.request(name, { mode: "shared", signal: closing.signal }, over).catch(over);
    begins(Number(room));
  }

  // A shared holder is a page waiting for a talk to end, not a talk.
  function find(): void {
    void locks.query().then(({ held }) => {
      for (const lock of held ?? []) {
        if (lock.mode === "exclusive") follow(lock.name);
      }
    });
  }

  // Listening first, so no talk falls between the two.
  const stopListening = browser.listen((said) => {
    if (typeof said === "object" && said !== null && "lock" in said) follow(said.lock);
  });
  const stopWaking = browser.waking(find);

  find();

  return {
    has: (chatId) => [...talks.values()].includes(chatId),
    close: () => {
      closing.abort();
      stopListening();
      stopWaking();
    }
  };
}
