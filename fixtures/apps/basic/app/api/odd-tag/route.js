import { revalidateTag } from 'next/cache';

// An app without TypeScript can pass anything.
export function POST() {
  revalidateTag(null, { expire: 0 });
  return new Response('done');
}
