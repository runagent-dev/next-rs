import Link from 'next/link';

export default function Home() {
  return (
    <nav>
      <Link href="/dash">Dashboard</Link> <Link href="/docs/a">Docs</Link>
    </nav>
  );
}
