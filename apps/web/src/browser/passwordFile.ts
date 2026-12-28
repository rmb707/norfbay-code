import { api } from "../api";

/** Saves the passwords that a browser or a password app exported to a file, and says what became of them. */
export async function bringPasswords(file: File): Promise<string> {
  const { saved, skipped } = await api.signInsImport(await file.text());
  return `${saved} ${saved === 1 ? "password" : "passwords"} imported${skipped ? `, ${skipped} left out without an address or password` : ""}. Delete ${file.name} now, anyone can read it`;
}
