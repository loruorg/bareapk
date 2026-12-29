/** Every indexable page. `updated` is the date its content last changed. */
export interface Page {
  path: string;
  title: string;
  updated: string;
}

export const pages: Page[] = [{ path: "/", title: "BareAPK: Android apps, without the phone", updated: "2026-12-30" }];
