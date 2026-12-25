import { connection } from 'next/server';
import { Suspense } from 'react';

async function Late() {
  await connection();
  await new Promise((resolve) => setTimeout(resolve, 800));
  return <p>late content</p>;
}

export default function Slow() {
  return (
    <>
      <p>first content</p>
      <Suspense fallback={<p>waiting</p>}>
        <Late />
      </Suspense>
    </>
  );
}
