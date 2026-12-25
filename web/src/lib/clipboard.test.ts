import { beforeEach, expect, test, vi } from "vitest";
import { copyText } from "./clipboard";

/** What the clipboard holds. */
let held = "";
let page: EventTarget;

/** A text that arrives when the test says so. */
function late() {
  let arrive = (_: string) => {};
  let fail = (_: Error) => {};
  const text = new Promise<string>((yes, no) => ([arrive, fail] = [yes, no]));
  return { text, arrive, fail };
}

const clipboard = {
  writeText: async (text: string) => void (held = text),
  // A browser takes the text when it is there, and nothing when it fails.
  write: async ([item]: { data: Record<string, Promise<Blob>> }[]) => {
    const blob = await item!.data["text/plain"]!.catch(() => {
      throw new Error("The browser could not read it.");
    });
    held = await blob.text();
  },
};

beforeEach(() => {
  held = "before";
  page = new EventTarget();
  vi.stubGlobal("addEventListener", page.addEventListener.bind(page));
  vi.stubGlobal("removeEventListener", page.removeEventListener.bind(page));
  vi.stubGlobal("navigator", { clipboard });
  vi.stubGlobal("ClipboardItem", class { constructor(readonly data: unknown) {} });
});

/** Both ways to wait: a browser takes a promise, or it has no `ClipboardItem`. */
const both = (name: string, work: () => Promise<void>) => {
  test(name, work);
  test(`${name}, in an old browser`, async () => {
    vi.stubGlobal("ClipboardItem", undefined);
    await work();
  });
};

both("a text is copied when it is there", async () => {
  await copyText("now");
  expect(held).toBe("now");
  const { text, arrive } = late();
  const copy = copyText(text);
  expect(held).toBe("now");
  arrive("a\r\nb");
  await copy;
  expect(held).toBe("a\r\nb");
});

test("the browser is asked at once, while it still knows the key", () => {
  const write = vi.spyOn(clipboard, "write");
  void copyText(late().text);
  expect(write).toHaveBeenCalledOnce();
  write.mockRestore();
});

both("a text that fails says why, and leaves the clipboard alone", async () => {
  const { text, fail } = late();
  const copy = copyText(text);
  fail(new Error("The result is closed."));
  await expect(copy).rejects.toThrow("The result is closed.");
  expect(held).toBe("before");
});

both("a browser that refuses is heard", async () => {
  vi.stubGlobal("navigator", { clipboard: { write: () => Promise.reject(new Error("No.")), writeText: () => Promise.reject(new Error("No.")) } });
  await expect(copyText("a")).rejects.toThrow("No.");
  await expect(copyText(Promise.resolve("a"))).rejects.toThrow("No.");
});

both("the newest copy counts, whichever text arrives first", async () => {
  const [old, young] = [late(), late()];
  const copies = [copyText(old.text), copyText(young.text)];
  young.arrive("young");
  await copies[1];
  old.arrive("old");
  await copies[0];
  expect(held).toBe("young");

  const [first, second] = [late(), late()];
  const others = [copyText(first.text), copyText(second.text)];
  first.arrive("first");
  await others[0];
  expect(held).toBe("young");
  second.arrive("second");
  await others[1];
  expect(held).toBe("second");
});

both("an old copy that fails says nothing after a newer one", async () => {
  const { text, fail } = late();
  const copy = copyText(text);
  await copyText("new");
  fail(new Error("The result is closed."));
  await copy;
  expect(held).toBe("new");
});

for (const kind of ["copy", "cut"]) {
  both(`what the browser itself takes with "${kind}" is newer too`, async () => {
    const { text, arrive } = late();
    const copy = copyText(text);
    page.dispatchEvent(new Event(kind));
    held = "by the browser";
    arrive("late");
    await copy;
    expect(held).toBe("by the browser");
  });
}

both("a copy that waits ends when the user leaves the window", async () => {
  const { text, arrive } = late();
  const copy = copyText(text);
  page.dispatchEvent(new Event("blur"));
  arrive("late");
  await expect(copy).rejects.toThrow("you left the window");
  expect(held).toBe("before");
  page.dispatchEvent(new Event("blur"));
  await copyText(Promise.resolve("again"));
  expect(held).toBe("again");
});
