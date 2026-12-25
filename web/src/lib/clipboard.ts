/** How many copies have begun, also those that the browser makes by itself. */
let copies = 0;

/**
 * Puts a text on the clipboard, or fails and leaves the clipboard as it was.
 *
 * Browsers allow this only shortly after a key or a click. So they are asked at once, also when the
 * text is still on its way. The newest copy counts: an older one that still waits then does nothing.
 */
export async function copyText(text: string | Promise<string>) {
  const mine = ++copies;
  if (typeof text === "string") return write(text);
  let left = false;
  const leave = () => (left = true);
  const newer = () => copies++;
  addEventListener("blur", leave);
  addEventListener("copy", newer, true);
  addEventListener("cut", newer, true);
  const ready = text
    .finally(() => {
      removeEventListener("blur", leave);
      removeEventListener("copy", newer, true);
      removeEventListener("cut", newer, true);
    })
    .then((text) => {
      if (mine !== copies) throw new Error("There is a newer copy.");
      // Another program may have copied something by now.
      if (left) throw new Error("Nothing was copied, because you left the window before the values were there. Copy again.");
      return text;
    });
  try {
    await (navigator.clipboard && typeof ClipboardItem === "function" ? promise(ready) : ready.then(write));
  } catch (e) {
    // What the newer copy says is what counts.
    if (mine === copies) throw e;
  }
}

async function promise(text: Promise<string>) {
  const blob = text.then((text) => new Blob([text], { type: "text/plain" }));
  // A browser that refuses at once does not look at it any more.
  blob.catch(() => {});
  // The text goes first, because its error says more than that of the clipboard.
  await Promise.all([text, navigator.clipboard.write([new ClipboardItem({ "text/plain": blob })])]);
}

async function write(text: string) {
  // The clipboard interface exists only on localhost and over HTTPS.
  if (navigator.clipboard) return navigator.clipboard.writeText(text);
  const focused = document.activeElement as HTMLElement | null;
  const area = document.createElement("textarea");
  // Some browsers copy only when something is selected.
  area.value = " ";
  let given = false;
  area.addEventListener("copy", (event) => {
    // A text field would turn every line ending into LF.
    event.clipboardData!.setData("text/plain", text);
    event.preventDefault();
    given = true;
  });
  // Nothing outside an open dialog can be selected.
  (document.querySelector("dialog:modal") ?? document.body).append(area);
  area.select();
  const allowed = document.execCommand("copy");
  area.remove();
  focused?.focus();
  if (!allowed || !given) {
    throw new Error("Nothing was copied, because the browser refused it. Without HTTPS, it allows copying only shortly after a key or a click.");
  }
}
