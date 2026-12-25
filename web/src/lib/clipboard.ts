/** The newest copy. An older one whose text is still on its way then does nothing. */
let newest = {};

/** Counts something as the newest copy that this module did not make. */
export const copiedElsewhere = () => void (newest = {});

/** Does the work of a copy, which can ask whether it is still the newest one. */
export async function asNewest(work: (isNewest: () => boolean) => Promise<void>) {
  const before = newest;
  const mine = {};
  newest = mine;
  const isNewest = () => newest === mine;
  try {
    await work(isNewest);
  } catch (e) {
    // What the newer copy says is what counts.
    if (!isNewest()) return;
    // This one copied nothing, so one that still waits is the newest again.
    newest = before;
    throw e;
  }
}

/** Puts a text on the clipboard, or fails and leaves the clipboard as it was. */
export const copyText = (text: string) => asNewest(() => write(text));

export async function write(text: string) {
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
