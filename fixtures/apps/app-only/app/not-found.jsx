import { unstable_cache } from 'next/cache';
import { cookies } from 'next/headers';

const time = unstable_cache(async () => Date.now(), ['not-found'], { tags: ['not-found'] });

export default async function NotFound() {
  async function leave() {
    'use server';
    (await cookies()).set('left', 'yes');
  }
  return (
    <form action={leave}>
      <h1>{`not found t=${await time()}`}</h1>
    </form>
  );
}
