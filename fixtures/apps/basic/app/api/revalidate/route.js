import { revalidatePath } from 'next/cache';

// ?path=, and ?type=layout for everything below it. ?after= waits so many milliseconds first.
export async function POST(request) {
  const query = new URL(request.url).searchParams;
  await new Promise((resolve) => setTimeout(resolve, Number(query.get('after') ?? 0)));
  revalidatePath(query.get('path'), query.get('type') ?? undefined);
  return new Response('done');
}
