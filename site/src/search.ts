/** Search in the documentation. The text of all pages is loaded with the first letter. */

interface Part {
  page: string;
  title: string;
  url: string;
  text: string;
}

const MOST = 8;

function rank(part: Part, words: string[]): number {
  const title = part.title.toLowerCase();
  const text = part.text.toLowerCase();
  let points = 0;
  for (const word of words) {
    const inTitle = title.indexOf(word);
    const inText = text.indexOf(word);
    if (inTitle < 0 && inText < 0) return 0;
    if (inTitle === 0) points += 12;
    else if (inTitle > 0) points += 8;
    if (inText >= 0) points += 2 + Math.min(3, text.split(word).length - 1);
  }
  return points;
}

/** The part of the text around the first word that fits. */
function around(text: string, words: string[]): string {
  const low = text.toLowerCase();
  const at = Math.min(...words.map((word) => low.indexOf(word)).filter((index) => index >= 0), text.length);
  const from = at === text.length ? 0 : Math.max(0, text.lastIndexOf(" ", Math.max(0, at - 40)) + 1);
  const piece = text.slice(from, from + 120);
  return `${from > 0 ? "…" : ""}${piece}${from + 120 < text.length ? "…" : ""}`;
}

export function mountSearch(form: HTMLFormElement) {
  const input = form.querySelector("input");
  const list = form.querySelector<HTMLElement>("[role=listbox]");
  const status = form.querySelector<HTMLElement>("[role=status]");
  if (!input || !list || !status) return;
  let parts: Promise<Part[]> | undefined;
  let chosen = -1;
  form.hidden = false;

  const load = () => {
    parts ??= fetch("/docs/search.json").then((answer) => {
      if (!answer.ok) throw new Error(`search.json: ${answer.status}`);
      return answer.json();
    });
    return parts;
  };
  const close = () => {
    list.hidden = true;
    input.setAttribute("aria-expanded", "false");
    input.removeAttribute("aria-activedescendant");
    chosen = -1;
  };
  const choose = (index: number) => {
    const options = [...list.querySelectorAll<HTMLElement>("[role=option]")];
    chosen = options.length ? (index + options.length) % options.length : -1;
    const option = options[chosen];
    if (!option) return;
    for (const other of options) other.setAttribute("aria-selected", String(other === option));
    option.scrollIntoView({ block: "nearest" });
    input.setAttribute("aria-activedescendant", option.id);
  };
  const find = async () => {
    const words = input.value.toLowerCase().split(/\s+/).filter(Boolean);
    status.textContent = "";
    if (!words.length) return close();
    let all: Part[];
    try {
      all = await load();
    } catch {
      parts = undefined;
      status.textContent = "The search did not load. Check your connection and type again.";
      return close();
    }
    // A later letter has its own answer.
    if (words.join(" ") !== input.value.toLowerCase().split(/\s+/).filter(Boolean).join(" ")) return;
    const best = all
      .map((part) => ({ part, points: rank(part, words) }))
      .filter(({ points }) => points > 0)
      .sort((a, b) => b.points - a.points)
      .slice(0, MOST);
    list.replaceChildren(
      ...best.map(({ part }, index) => {
        const link = document.createElement("a");
        link.href = part.url;
        link.id = `found-${index}`;
        link.role = "option";
        link.tabIndex = -1;
        const title = document.createElement("strong");
        title.textContent = part.title === part.page ? part.title : `${part.page}: ${part.title}`;
        const text = document.createElement("span");
        text.textContent = around(part.text, words);
        link.append(title, text);
        return link;
      }),
    );
    if (!best.length) {
      close();
      status.textContent = `Nothing found for "${input.value.trim()}".`;
      return;
    }
    list.hidden = false;
    input.setAttribute("aria-expanded", "true");
    choose(0);
  };

  input.addEventListener("focus", () => load().catch(() => (parts = undefined)), { once: true });
  input.addEventListener("input", find);
  input.addEventListener("keydown", (event) => {
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      choose(chosen + (event.key === "ArrowDown" ? 1 : -1));
    } else if (event.key === "Escape") {
      if (list.hidden) input.value = "";
      close();
    }
  });
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    list.querySelector<HTMLAnchorElement>("[aria-selected=true]")?.click();
  });
  form.addEventListener("focusout", (event) => {
    if (!form.contains(event.relatedTarget as Node | null)) close();
  });
  list.addEventListener("click", close);
  addEventListener("keydown", (event) => {
    const typing = (event.target as Element).closest?.("input, textarea, [contenteditable]");
    if (event.key !== "/" || typing || event.metaKey || event.ctrlKey || event.altKey) return;
    event.preventDefault();
    input.focus();
  });
}
