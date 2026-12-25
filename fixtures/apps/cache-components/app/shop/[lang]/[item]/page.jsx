import { Suspense } from 'react';

export const generateStaticParams = () => [{ lang: 'en', item: '1' }];

async function Item({ params }) {
  return <p>{JSON.stringify(await params)}</p>;
}

export default ({ params }) => <Suspense fallback={<p>wait</p>}><Item params={params} /></Suspense>;
