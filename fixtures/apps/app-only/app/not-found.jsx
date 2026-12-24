import { unstable_cache } from 'next/cache';

const time = unstable_cache(async () => Date.now(), ['not-found'], { tags: ['not-found'] });

export default async function NotFound() {
  return <h1>{`not found t=${await time()}`}</h1>;
}
