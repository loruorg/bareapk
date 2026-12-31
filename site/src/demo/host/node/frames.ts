/** Messages between a controller and its session as bytes: two lengths of four bytes, a JSON text, then bytes beside it. */

const HEAD = 8;
const MOST_TEXT = 64 * 2 ** 20;
const MOST_PAYLOAD = 2 ** 30;

export interface Frame {
  readonly text: string;
  readonly payload: Uint8Array;
}

export function toBytes({ text, payload }: Frame): Uint8Array {
  const body = new TextEncoder().encode(text);
  const bytes = new Uint8Array(HEAD + body.length + payload.length);
  const head = new DataView(bytes.buffer);
  head.setUint32(0, body.length, true);
  head.setUint32(4, payload.length, true);
  bytes.set(body, HEAD);
  bytes.set(payload, HEAD + body.length);
  return bytes;
}

/** The messages in a stream of bytes, which cuts them anywhere. */
export async function* framesOf(stream: AsyncIterable<Uint8Array>): AsyncGenerator<Frame> {
  let parts: Uint8Array[] = [];
  let count = 0;
  let wanted = HEAD;
  let head: { text: number; payload: number } | undefined;
  for await (const part of stream) {
    parts.push(part);
    count += part.length;
    if (count < wanted) continue;
    let bytes: Uint8Array = Buffer.concat(parts);
    while (bytes.length >= wanted) {
      const now = bytes.subarray(0, wanted);
      bytes = bytes.subarray(wanted);
      if (head) {
        yield { text: new TextDecoder().decode(now.subarray(0, head.text)), payload: now.slice(head.text) };
        head = undefined;
        wanted = HEAD;
      } else {
        const lengths = new DataView(now.buffer, now.byteOffset, HEAD);
        head = { text: lengths.getUint32(0, true), payload: lengths.getUint32(4, true) };
        if (head.text > MOST_TEXT || head.payload > MOST_PAYLOAD) throw new Error("a message is too long");
        wanted = head.text + head.payload;
      }
    }
    parts = [bytes];
    count = bytes.length;
  }
  if (count > 0 || head) throw new Error("the stream ends in the middle of a message");
}

/** The first message, as far as this side reads it. The program gets all the rest as it is. */
export interface Start {
  readonly type: "start";
  readonly options: {
    readonly image: string;
    readonly apks: readonly string[];
    readonly display?: { readonly width: number; readonly height: number };
  };
}

function isStart(message: unknown): message is Start {
  if (typeof message !== "object" || message === null || !("type" in message) || message.type !== "start") return false;
  if (!("options" in message) || typeof message.options !== "object" || message.options === null) return false;
  const { options } = message;
  return "image" in options && typeof options.image === "string" && "apks" in options && Array.isArray(options.apks);
}

export function startOf(first: Frame | undefined): Start {
  const message: unknown = first && JSON.parse(first.text);
  if (!isStart(message)) throw new Error("the first message must say what to start");
  return message;
}
