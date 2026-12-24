export function generateStaticParams() {
  return [{ slug: 'a' }];
}

export default async function Doc({ params }) {
  return <h1>doc {(await params).slug}</h1>;
}
