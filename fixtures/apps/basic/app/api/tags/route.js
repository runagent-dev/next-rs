import { revalidateTag } from 'next/cache';

// Revalidates ?n= tags of ?size= characters that need three bytes each, after ?after= milliseconds.
export async function POST(request) {
  const query = new URL(request.url).searchParams;
  console.log('the tags wait');
  await new Promise((resolve) => setTimeout(resolve, Number(query.get('after'))));
  for (let i = 0; i < Number(query.get('n')); i++) revalidateTag(`${i}${'漢'.repeat(Number(query.get('size')))}`, { expire: 0 });
  return new Response('done');
}
