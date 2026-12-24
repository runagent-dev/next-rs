import { connection } from 'next/server';
import { Suspense } from 'react';

async function Stamp() {
  'use cache';
  return <p>{`built at ${Date.now()}`}</p>;
}

async function Late() {
  await connection();
  return <p>rendered for this request</p>;
}

// A shell from the build with a hole in it.
export default () => (
  <>
    <Stamp />
    <Suspense fallback={<p>waiting</p>}>
      <Late />
    </Suspense>
  </>
);
