import { cacheLife } from 'next/cache';

// No timer makes it again, but after ten minutes it is too old to show.
export default async function Expires() {
  'use cache';
  cacheLife({ revalidate: Infinity, expire: Infinity });
  cacheLife({ expire: 600 });
  return <p>expires</p>;
}
