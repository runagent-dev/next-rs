import { connection } from 'next/server';
import { Suspense } from 'react';
import { posts } from '../posts';

// For each request, with a value that is shared.
async function Posts() {
  await connection();
  return <p>{`posts=${await posts()};`}</p>;
}

export default () => (
  <Suspense>
    <Posts />
  </Suspense>
);
