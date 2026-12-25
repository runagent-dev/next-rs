import Link from 'next/link';

export default () => (
  <>
    <h1>Welcome</h1>
    {Array.from({ length: 20 }, (_, i) => <p key={i}>A paragraph of a landing page, number {i}. It has some text, as such pages do.</p>)}
    <Link href="/guide/1">Guide</Link>
  </>
);
