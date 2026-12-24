/** Steam's wide key art for the game whose portrait cover this is; null for any other image. */
export function wideArt(cover: string | null): string | null {
  const portrait = /\/library_600x900(?:_2x)?\.jpg$/u;
  return cover && portrait.test(cover) ? cover.replace(portrait, '/library_hero.jpg') : null;
}
