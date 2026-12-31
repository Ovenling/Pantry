import { chosenShelf, errorMessage, listShelves, sendingMessage, shelfChoices } from "./shared.mjs";

const api = globalThis.browser ?? globalThis.chrome;
const picker = document.querySelector("#shelf");
const status = document.querySelector("#status");
const retry = document.querySelector("#retry");
const sendPage = document.querySelector("#send-page");
const sendStatus = document.querySelector("#send-status");
let saved = null;

async function refresh() {
  picker.disabled = true;
  sendPage.disabled = true;
  retry.hidden = true;
  status.textContent = "Loading shelves…";
  try {
    saved = await chosenShelf(api);
    // Display the current preference even if Pantry is disconnected.
    render(shelfChoices([], saved));
    const shelves = await listShelves(api);
    render(shelfChoices(shelves, saved));
    status.textContent = saved && !shelves.includes(saved)
      ? "The destination shelf is unavailable. Choose another shelf."
      : "";
    picker.disabled = false;
  } catch (error) {
    status.textContent = errorMessage(error);
    retry.hidden = false;
  } finally {
    sendPage.disabled = false;
  }
}

function render(choices) {
  picker.replaceChildren(...choices.map(({ value, label, disabled = false }) => {
    const option = new Option(label, value);
    option.disabled = disabled;
    return option;
  }));
  picker.value = saved ?? "";
}

picker.addEventListener("change", async () => {
  const value = picker.value;
  picker.disabled = true;
  sendPage.disabled = true;
  try {
    if (value) await api.storage.local.set({ shelf: value });
    else await api.storage.local.remove("shelf");
    saved = value || null;
    status.textContent = "";
  } catch {
    picker.value = saved ?? "";
    status.textContent = "Couldn’t save the destination shelf. Choose it again to retry.";
  } finally {
    picker.disabled = false;
    sendPage.disabled = false;
  }
});

sendPage.addEventListener("click", async () => {
  const pickerWasDisabled = picker.disabled;
  picker.disabled = true;
  retry.disabled = true;
  sendPage.disabled = true;
  sendStatus.textContent = sendingMessage;
  try {
    const [tab] = await api.tabs.query({ active: true, currentWindow: true });
    try {
      const result = await api.runtime.sendMessage({ type: "send-page", url: tab?.url });
      sendStatus.textContent = result?.message ?? errorMessage(new Error("uncertain-result"));
    } catch {
      sendStatus.textContent = errorMessage(new Error("uncertain-result"));
    }
  } catch {
    sendStatus.textContent = "Couldn’t read the active tab. Try again from the page context menu.";
  } finally {
    picker.disabled = pickerWasDisabled;
    retry.disabled = false;
    sendPage.disabled = false;
  }
});

retry.addEventListener("click", refresh);
void refresh();
