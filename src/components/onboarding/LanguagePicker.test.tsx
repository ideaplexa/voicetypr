import { fireEvent, render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { LanguagePicker } from "./LanguagePicker";

const search = (text: string) =>
  fireEvent.change(screen.getByRole("textbox", { name: "Search language" }), { target: { value: text } });

it.each([
  ["हिन्दी", "hi"],
  ["বাংলা", "bn"],
  ["日本語", "ja"],
  ["العربية", "ar"],
  ["francais", "fr"],
  ["Germ", "de"],
])("finds a language by what its speakers type: %s", (text, code) => {
  const change = vi.fn();
  render(<LanguagePicker language="en" onLanguageChange={change} />);
  search(text);
  const found = screen.getAllByRole("option");
  expect(found).toHaveLength(1);
  fireEvent.click(found[0]!);
  expect(change).toHaveBeenCalledWith(code);
});

it("says when nothing matches and brings the list back", () => {
  render(<LanguagePicker language="en" onLanguageChange={vi.fn()} />);
  search("klingon");
  expect(screen.queryAllByRole("option")).toHaveLength(0);
  expect(screen.getByRole("status")).toHaveTextContent("No language matches “klingon”");
  fireEvent.click(screen.getByRole("button", { name: "Show all languages" }));
  expect(screen.getAllByRole("option").length).toBeGreaterThan(50);
});
