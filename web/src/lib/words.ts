// Dates, times and lists of names, the way the page's language writes them.
const language = () => document.documentElement.lang;

export const day = (at: number) =>
  new Intl.DateTimeFormat(language(), { dateStyle: "medium" }).format(at);

export const list = (names: string[]) => new Intl.ListFormat(language()).format(names);

export const time = (at: number) =>
  new Intl.DateTimeFormat(language(), { timeStyle: "medium" }).format(at);
