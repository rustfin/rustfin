// The setup code while it is typed: in groups of four, however it was pasted.
const SYMBOL = /[0-9a-z]/gi;

export const grouped = (typed: string) =>
  (typed.match(SYMBOL)?.join("") ?? "").toUpperCase().replace(/.{4}(?=.)/g, "$&-");

/** Groups what is in the field, and leaves the cursor behind the same symbol. */
export function regroup(field: HTMLInputElement) {
  const before = grouped(field.value.slice(0, field.selectionStart ?? undefined));
  field.value = grouped(field.value);
  field.setSelectionRange(before.length, before.length);
  return field.value;
}
