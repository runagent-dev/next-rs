import { revalidatePath, revalidateTag } from 'next/cache';

// ?tag= or ?path=
export async function POST(request) {
  const { searchParams } = new URL(request.url);
  if (searchParams.has('tag')) revalidateTag(searchParams.get('tag'), { expire: 0 });
  else revalidatePath(searchParams.get('path'));
  return new Response('done');
}
