import { homedir } from "node:os";
import { join } from "node:path";

import { settings, voiceKey } from "./settings";

// Whoever fills `agency/machines` (bmo-app-sdk's `docs/slots.md`): how a node is reached by its name and the
// arguments of a batch SSH login to it, asked under the voice's key alone. Bodies are camelCase, and a refusal is an
// answer of its own.

// An ssh node by its host, port, account, key and shell, or a hub node through its hub by the hub's address, its
// token file and the agent the node attaches as; with the services its role reserves it for, joined by `+`.
export type NodeTarget = (
  | { kind: "ssh"; host: string; port: number; user: string; keyPath?: string | null; shell?: string | null; sshArgs?: string[] | null }
  | { kind: "hub"; hubAddress: string; hubTokenFile: string; agentName: string }
) & { role?: string | null };

export type HubTarget = Extract<NodeTarget, { kind: "hub" }>;

// Whoever keeps the machines refused, did not answer, or is not there.
export class NodeServiceError extends Error {
  constructor(said: string) {
    super(said);
    this.name = "NodeServiceError";
  }
}

// The code `slot` ends with where nothing fills the slot.
const UNFILLED = 3;

let filled: string | null | undefined;

// The address of whoever fills `agency/machines`, none where nothing does; read once, as a script runs briefly.
export function machinesAddress(): string | null {
  if (filled !== undefined) {
    return filled;
  }

  const command = join(process.env["HOME"] ?? homedir(), ".local/share/bmo-app/deploy/bin/bmo-app-declare");
  const asked = Bun.spawnSync([command, "slot", "agency/machines", "--namespace", "voice"], {
    env: { ...process.env, BMO_DATA_DIR: settings().data_root },
  });

  if (asked.exitCode !== 0 && asked.exitCode !== UNFILLED) {
    throw new NodeServiceError(`who keeps the machines could not be read: ${asked.stderr.toString().trim()}`);
  }

  filled = asked.exitCode === UNFILLED ? null : asked.stdout.toString().trim();

  return filled;
}

async function ask<T>(path: string): Promise<T> {
  const address = machinesAddress();
  const key = voiceKey();

  if (address === null) {
    throw new NodeServiceError("nothing fills agency/machines");
  }

  if (key === null) {
    throw new NodeServiceError("the voice has no key of its own");
  }

  let answer: Response;

  try {
    answer = await fetch(`${address.replace(/\/+$/, "")}${path}`, { headers: { authorization: `Bearer ${key}` } });
  } catch (error) {
    throw new NodeServiceError(`the machines service did not answer: ${error instanceof Error ? error.message : String(error)}`);
  }

  const read = (await answer.json().catch(() => null)) as (Record<string, unknown> & { answered?: boolean; refusal?: { message?: string }; error?: string }) | null;

  if (!answer.ok || read === null) {
    throw new NodeServiceError(`the machines service answered ${answer.status}${read?.error === undefined ? "" : `: ${read.error}`}`);
  }

  if (read.answered === false) {
    throw new NodeServiceError(`the machines service refused: ${read.refusal?.message ?? "no reason given"}`);
  }

  return read as T;
}

// How a node is reached by its name.
export async function nodeTarget(name: string): Promise<NodeTarget> {
  return await ask<NodeTarget>(`/nodes/${encodeURIComponent(name)}/target`);
}

// The arguments that open a batch SSH login to a node, ahead of the command, as the node's target lays them out;
// null where the node has no SSH route (a hub node).
export async function nodeLogin(name: string): Promise<string[] | null> {
  const target = await nodeTarget(name);

  return target.kind === "ssh" ? (target.sshArgs ?? null) : null;
}

// Why a node's role keeps a service off it, or null where the node carries it: a node with no role carries every
// service, and one with a role only those it names.
export function reservedAgainst(target: NodeTarget, service: string): string | null {
  const role = target.role ?? null;

  return role === null || role.split("+").includes(service) ? null : `the node is reserved for ${role} and carries no ${service}`;
}
