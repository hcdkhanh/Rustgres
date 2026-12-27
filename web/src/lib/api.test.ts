import { expect, test } from "vitest";
import { readEvents, type StreamItem } from "./api";

const text = '["é😀",null]\n["last"]\n{"type":"tx","state":"auto"}\n';
const bytes = new TextEncoder().encode(text);

async function read(chunks: Uint8Array[]): Promise<StreamItem[]> {
  const body = new ReadableStream({
    start(controller) {
      for (const chunk of chunks) controller.enqueue(chunk);
      controller.close();
    },
  });
  const items: StreamItem[] = [];
  for await (const item of readEvents(new Response(body))) items.push(item);
  return items;
}

test("lines and characters may be split anywhere", async () => {
  const expected = [["é😀", null], ["last"], { type: "tx", state: "auto" }];
  for (let cut = 0; cut <= bytes.length; cut++) {
    expect(await read([bytes.slice(0, cut), bytes.slice(cut)])).toEqual(expected);
  }
  expect(await read([...bytes].map((b) => Uint8Array.of(b)))).toEqual(expected);
});

test("an answer that ends anywhere before its last event broke off", async () => {
  const end = bytes.length - 1;
  for (let cut = 0; cut < end; cut++) await expect(read([bytes.slice(0, cut)]), String(cut)).rejects.toThrow("broke off");
  // Only the line break is missing.
  await expect(read([bytes.slice(0, end)])).resolves.toHaveLength(3);
  // The state of the transaction comes last, so what follows it is not whole either.
  await expect(read([bytes, bytes.slice(0, 13)])).rejects.toThrow("broke off");
  for await (const _ of readEvents(new Response(text))) break;
});

test("a connection that is lost in the middle is told in the same words", async () => {
  let sent = false;
  const body = new ReadableStream({
    pull(controller) {
      if (sent) controller.error(new TypeError("network error"));
      else controller.enqueue(bytes.slice(0, 20));
      sent = true;
    },
  });
  const lost = async () => {
    for await (const _ of readEvents(new Response(body)));
  };
  await expect(lost()).rejects.toThrow("The answer of Rustgres broke off");
});
