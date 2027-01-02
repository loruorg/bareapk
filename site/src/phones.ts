/** One app on three phones: the visitor picks a phone and opens a part of its file, and the app shows what it reads there. */

/** Pixels that a finger goes to the side for the next phone. */
const SWIPE = 40;

export function mountPhones(place: HTMLElement) {
  const body = place.querySelector<HTMLElement>(".case");
  const names = [...place.querySelectorAll<HTMLInputElement>('[name="phone"]')];
  const parts = [...place.querySelectorAll<HTMLDetailsElement>("details")];
  const shots = new Map(
    [...place.querySelectorAll<HTMLElement>("[data-shot]")].map((shot) => [shot.dataset.shot, shot]),
  );
  let shown = place.querySelector<HTMLElement>(".shot.on");
  if (!body || !shown) return;
  let part = parts.find(({ open }) => open)?.dataset.part;

  const phone = () => names.find(({ checked }) => checked);
  const wanted = () => shots.get(`${phone()?.value} ${part}`);
  /** It comes from the server now, and not only when somebody sees it. */
  const load = (shot: Element | undefined) => {
    const image = shot?.querySelector("img");
    if (image) image.loading = "eager";
    return image?.decode().catch(() => {});
  };

  const show = async () => {
    const next = wanted();
    if (!next || next === shown) return;
    await load(next);
    // Somebody was faster than the picture.
    if (next !== wanted() || next === shown) return;
    for (const shot of shots.values()) shot.classList.remove("under");
    shown?.classList.replace("on", "under");
    next.classList.add("on");
    shown = next;
    place.classList.add("moves");
    body.setAttribute("style", phone()?.dataset.frame ?? "");
    // The same part of the other phones is the next that somebody asks for.
    for (const { value } of names) load(shots.get(`${value} ${part}`));
  };

  for (const name of names) name.addEventListener("change", show);
  for (const details of parts)
    details.addEventListener("toggle", () => {
      if (!details.open) return;
      part = details.dataset.part;
      show();
    });

  let from: PointerEvent | undefined;
  body.addEventListener("pointerdown", (event) => {
    from = event;
  });
  body.addEventListener("pointerup", (event) => {
    const way = event.clientX - (from?.clientX ?? event.clientX);
    from = undefined;
    if (Math.abs(way) < SWIPE) return;
    const at = names.findIndex(({ checked }) => checked);
    const next = names[(at + (way < 0 ? 1 : names.length - 1)) % names.length];
    if (!next) return;
    next.checked = true;
    show();
  });

  place.classList.add("live");
}
