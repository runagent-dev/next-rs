import { revalidateTag } from 'next/cache';

export function POST() {
  revalidateTag('not-found', { expire: 0 });
  return new Response('done');
}
