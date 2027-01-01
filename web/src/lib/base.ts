/** Joins a path from the root of the app onto the base path that it is served under. */
export function withBase(base: string, path: string): string {
  const root = base.endsWith("/") ? base : `${base}/`;
  return path.startsWith("/") ? `${root}${path.slice(1)}` : `${root}${path}`;
}
