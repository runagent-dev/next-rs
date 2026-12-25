export function generateStaticParams() {
  return [{ slug: 'a' }];
}

export default async function Doc({ params }) {
  const { slug } = await params;
  return <h1>{slug}</h1>;
}
