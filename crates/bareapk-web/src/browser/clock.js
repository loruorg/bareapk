// The time of the phone for a page and for a worker, when it is not that of the computer. The browser itself keeps the true time,
// because it checks the certificates of servers with it. Pages ask for the time very often, so nothing is changed before that is
// necessary.
(answer, first) => {
  /** Milliseconds that the phone is ahead of the computer. */
  let ahead = 0, isMoved = false;
  const Own = Date, { now: ownNow, parse } = Date;
  const now = () => ownNow() + ahead;

  /** Changes what somebody gives to a method or a setter. */
  const adapt = (owner, name, part, make) => {
    const own = owner && Object.getOwnPropertyDescriptor(owner, name);
    if (!own?.[part]) return;
    own[part] = new Proxy(own[part], { apply: (original, self, given) => Reflect.apply(original, self, make(given)) });
    Object.defineProperty(owner, name, own);
  };
  const replace = (name, changed) => {
    Object.defineProperty(globalThis[name].prototype, "constructor", { value: changed, writable: true, configurable: true });
    Object.defineProperty(globalThis, name, { value: changed, writable: true, configurable: true });
  };

  const moveDate = () => {
    answer(Own, "now", (own) => own + ahead);
    replace("Date", new Proxy(Own, {
      construct: (own, given, made) => Reflect.construct(own, given.length ? given : [now()], made),
      apply: () => new Own(now()).toString(),
    }));
    const format = Intl.DateTimeFormat.prototype;
    /** A format gives the same function each time. */
    const known = new WeakMap();
    answer(format, "format", (own) => {
      if (!known.has(own)) known.set(own, new Proxy(own, { apply: (f, self, [time = now()]) => f(time) }));
      return known.get(own);
    });
    adapt(format, "formatToParts", "value", ([time = now()]) => [time]);
  };

  const moveTemporal = () => {
    const { Instant, Now } = globalThis.Temporal ?? {};
    if (!Now) return;
    const { zonedDateTimeISO } = Now;
    const later = (instant) => Instant.fromEpochNanoseconds(instant.epochNanoseconds + BigInt(ahead) * 1000000n);
    const at = (zone) => {
      const own = zonedDateTimeISO.apply(Now, zone);
      return later(own.toInstant()).toZonedDateTimeISO(own.timeZoneId);
    };
    answer(Now, "instant", later);
    answer(Now, "zonedDateTimeISO", (_, self, given) => at(given));
    answer(Now, "plainDateTimeISO", (_, self, given) => at(given).toPlainDateTime());
    answer(Now, "plainDateISO", (_, self, given) => at(given).toPlainDate());
    answer(Now, "plainTimeISO", (_, self, given) => at(given).toPlainTime());
  };

  /** The start of a document does not move when somebody sets the clock later. */
  const moveStart = () => {
    const begun = (time) => time && time + first;
    const all = (times) => Object.fromEntries(Object.entries(times).map(([name, time]) => [name, begun(time)]));
    const { prototype } = Performance, timing = globalThis.PerformanceTiming?.prototype;
    answer(prototype, "timeOrigin", begun);
    answer(prototype, "toJSON", (own) => ({ ...own, timeOrigin: begun(own.timeOrigin), ...(own.timing && { timing: all(own.timing) }) }));
    for (const name of Object.keys(timing ?? {})) if (name !== "toJSON") answer(timing, name, begun);
    answer(timing, "toJSON", all);
  };

  const moveFiles = () => {
    const OwnFile = globalThis.File;
    if (!OwnFile) return;
    /** Files that the page has made. All others come from the disk of the computer. */
    const made = new WeakSet();
    replace("File", new Proxy(OwnFile, {
      construct: (own, given, target) => {
        const [parts, name, how] = given;
        const file = Reflect.construct(own, given.length < 2 ? given : [parts, name, { ...how, lastModified: how?.lastModified ?? now() }], target);
        made.add(file);
        return file;
      },
    }));
    answer(OwnFile.prototype, "lastModified", (own, self) => (made.has(self) ? own : own + ahead));
    answer(OwnFile.prototype, "lastModifiedDate", (own, self) => (made.has(self) ? own : new Own(own.getTime() + ahead)));
  };

  const moveDocument = () => {
    const page = globalThis.Document?.prototype, place = globalThis.GeolocationPosition?.prototype;
    answer(place, "timestamp", (own) => own + ahead);
    answer(place, "toJSON", (own) => ({ ...own, timestamp: own.timestamp + ahead }));
    // The browser compares the end of a cookie with the true time.
    adapt(page, "cookie", "set", ([text]) => [String(text).replace(/(;\s*expires\s*=)([^;]*)/i, (whole, name, end) => {
      const time = parse(end);
      return Number.isNaN(time) ? whole : `${name} ${new Own(Math.max(time - ahead, 0)).toUTCString()}`;
    })]);
    adapt(globalThis.CookieStore?.prototype, "set", "value", (given) => (
      typeof given[0]?.expires === "number" ? [{ ...given[0], expires: given[0].expires - ahead }] : given
    ));
    // A document without a date of its own says the present time.
    answer(page, "lastModified", (own) => {
      if (Math.abs(parse(own) - ownNow()) > 2000) return own;
      const time = new Own(now()), two = (number) => String(number).padStart(2, "0");
      const day = [two(time.getMonth() + 1), two(time.getDate()), time.getFullYear()].join("/");
      return `${day} ${[time.getHours(), time.getMinutes(), time.getSeconds()].map(two).join(":")}`;
    });
  };

  const set = (offset) => {
    ahead = offset;
    if (isMoved || !offset) return;
    isMoved = true;
    for (const move of [moveDate, moveTemporal, moveFiles, moveDocument]) move();
  };
  set(first);
  if (first) moveStart();
  return set;
}
