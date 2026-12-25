import { existsSync } from 'node:fs';
import { revalidatePath } from 'next/cache';

// ?path=, and ?type=layout for everything below it. ?until= waits first until
// there is such a file.
export async function POST(request) {
  const query = new URL(request.url).searchParams;
  const file = query.get('until');
  while (file && !existsSync(/* turbopackIgnore: true */ file)) await new Promise((resolve) => setTimeout(resolve, 20));
  revalidatePath(query.get('path'), query.get('type') ?? undefined);
  return new Response('done');
}
