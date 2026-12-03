/**
 * pidoors — `delegate` tool.
 *
 * Installed by pidoors into ~/.pi/agent/extensions/pidoors-delegate/. Lets an
 * agent hand a task to another agent in the same pidoors session. Inert
 * unless pidoors started the process: it needs PIDOORS_SOCKET and
 * PIDOORS_CAN_DELEGATE=1, so plain `pi` never sees the tool.
 */
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { connect } from "node:net";
import { Type } from "typebox";

const SOCKET = process.env.PIDOORS_SOCKET;
const CAN = process.env.PIDOORS_CAN_DELEGATE === "1";
const AGENTS = (process.env.PIDOORS_AGENTS ?? "").split(",").filter(Boolean);

interface DelegateResult {
	ok: boolean;
	reply?: string;
	error?: string;
}

function ask(payload: unknown): Promise<DelegateResult> {
	return new Promise((resolve, reject) => {
		const sock = connect(SOCKET as string, () => {
			sock.end(JSON.stringify(payload) + "\n");
		});
		let buf = "";
		sock.setEncoding("utf8");
		sock.on("data", (chunk: string) => {
			buf += chunk;
		});
		sock.on("end", () => {
			try {
				resolve(JSON.parse(buf) as DelegateResult);
			} catch {
				reject(new Error(`pidoors returned invalid JSON: ${buf.slice(0, 200)}`));
			}
		});
		sock.on("error", (e) => reject(new Error(`pidoors delegate socket: ${e.message}`)));
	});
}

export default function (pi: ExtensionAPI) {
	if (!SOCKET || !CAN) return;
	pi.registerTool({
		name: "convene",
		label: "convene",
		description:
			`Put a question to the whole team at once. Every teammate (${AGENTS.join(", ") || "(none)"}) answers in parallel; ` +
			`their takes are then delivered to you together to synthesise. Use for questions that concern everyone.`,
		parameters: Type.Object({
			topic: Type.String({ description: "The question or problem for the team" }),
		}),
		async execute(_toolCallId, params: { topic: string }) {
			let res: DelegateResult & { members?: string[] };
			try {
				res = await ask({ type: "convene", from: process.env.PIDOORS_AGENT, to: "", task: params.topic, topic: params.topic });
			} catch (e) {
				return { content: [{ type: "text", text: `convene failed: ${(e as Error).message}` }] };
			}
			if (!res.ok) return { content: [{ type: "text", text: res.error ?? "convene failed" }] };
			return {
				content: [{ type: "text", text: `Round-table convened with ${res.members?.join(", ") ?? "the team"}. Their takes will arrive in your chat shortly; wait for them before synthesising.` }],
			};
		},
	});
	pi.registerTool({
		name: "delegate",
		label: "delegate",
		description:
			`Hand a task to another agent in this pidoors session and wait for its reply. ` +
			`Available agents: ${AGENTS.join(", ") || "(none)"}. ` +
			`Use this when a task is better done by a specialist (for example a code review by \`reviewer\`). ` +
			`The reply is returned as the tool result. Chains are limited to 3 hops. For the whole team at once, use \`convene\`.`,
		parameters: Type.Object({
			to: Type.String({ description: "Target agent name" }),
			task: Type.String({ description: "Self-contained description of what to do" }),
		}),
		async execute(_toolCallId, params: { to: string; task: string }) {
			let res: DelegateResult;
			try {
				res = await ask({ type: "delegate", from: process.env.PIDOORS_AGENT, to: params.to, task: params.task });
			} catch (e) {
				return { content: [{ type: "text", text: `delegate failed: ${(e as Error).message}` }] };
			}
			if (!res.ok) return { content: [{ type: "text", text: res.error ?? "delegate failed" }] };
			return { content: [{ type: "text", text: `Reply from ${params.to}:\n\n${res.reply ?? "(empty reply)"}` }] };
		},
	});
}
