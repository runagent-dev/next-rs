// Every path is known at build time, and their names need encoding in a URL.
export const dynamicParams = false;

export function generateStaticParams() {
  return ['café', 'a b', '100%', 'x/y'].map((slug) => ({ slug }));
}

export default async function Word({ params }) {
  return <h1>word {(await params).slug}</h1>;
}
