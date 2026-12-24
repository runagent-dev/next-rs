import { revalidatePath } from 'next/cache';

// ?path=, and ?type=layout for everything below it.
export function POST(request) {
  const query = new URL(request.url).searchParams;
  revalidatePath(query.get('path'), query.get('type') ?? undefined);
  return new Response('done');
}
