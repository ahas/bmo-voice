import { settings, voiceKey } from "./settings";

// Whether a live talk stands, asked of the receiver (its `GET /live-talks`) before the speech server is stopped.

const answerMs = 10_000;

// Why the server may not be stopped now: a talk stands, or whether one does cannot be told. Null where none stands.
async function talkInTheWay(): Promise<string | null> {
  const address = settings().units?.receiver?.address;
  const key = voiceKey();

  if (address === undefined) {
    return "whether a live talk stands cannot be told: the settings name no [units.receiver]";
  }

  if (key === null) {
    return "whether a live talk stands cannot be told: the voice has no key of its own";
  }

  let rooms: unknown;

  try {
    const answer = await fetch(`${address.replace(/\/+$/, "")}/live-talks`, {
      headers: { authorization: `Bearer ${key}` },
      signal: AbortSignal.timeout(answerMs),
    });

    if (!answer.ok) {
      return `whether a live talk stands cannot be told: the receiver answered ${answer.status}`;
    }

    rooms = ((await answer.json()) as { rooms?: unknown } | null)?.rooms;
  } catch (error) {
    return `whether a live talk stands cannot be told: the receiver did not answer: ${error instanceof Error ? error.message : String(error)}`;
  }

  if (typeof rooms !== "number" || !Number.isInteger(rooms) || rooms < 0) {
    return "whether a live talk stands cannot be told: the receiver's answer holds no count of rooms";
  }

  return rooms === 0 ? null : `a live talk stands (rooms: ${rooms})`;
}

export async function refuseDuringTalk(): Promise<void> {
  const why = await talkInTheWay();

  if (why !== null) {
    throw new Error(`the speech server is not restarted or stopped: ${why}. Where it cannot wait, restart, stop, push, sync, lay and install go ahead with --urgent '<why>'`);
  }
}
