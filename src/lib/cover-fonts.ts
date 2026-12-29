import { invoke } from "./invoker";

export interface CoverFontFamily {
  /** Font family saved with the cover text. */
  family: string;
  /** Chinese family name, when the font provides one. */
  localized: string | null;
  /** Whether the font itself contains common Chinese characters. */
  chinese: boolean;
}

/** Keep the backend's order within each group and the original selection objects. */
export function chineseFontsFirst(fonts: CoverFontFamily[]): CoverFontFamily[] {
  return [...fonts.filter((font) => font.chinese), ...fonts.filter((font) => !font.chinese)];
}

export function filterFontFamilies(fonts: CoverFontFamily[], query: string): CoverFontFamily[] {
  const term = query.trim().toLowerCase();
  if (!term) return fonts;
  return fonts.filter(
    (font) => font.family.toLowerCase().includes(term) || font.localized?.toLowerCase().includes(term),
  );
}

let families: Promise<CoverFontFamily[]> | null = null;

/** Installed families on the machine doing the encoding, loaded once. */
export function loadCoverFontFamilies(): Promise<CoverFontFamily[]> {
  families ??= invoke<CoverFontFamily[]>("get_cover_font_families").catch((error) => {
    families = null;
    throw error;
  });
  return families;
}
