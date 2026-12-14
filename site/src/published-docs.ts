// SPDX-License-Identifier: MIT OR Apache-2.0
import { getCollection } from 'astro:content';

export const publishedDocSlugs = new Set(
  (await getCollection('docs', ({ data }) => !data.draft)).map(({ id }) => id),
);

export function publishedSlug(pathname: string): string {
  const base = import.meta.env.BASE_URL.replace(/\/$/, '');
  return pathname.slice(base.length).replace(/^\/|\/$/g, '');
}
