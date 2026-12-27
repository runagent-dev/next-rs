export const dynamicParams = true;
export const generateStaticParams = () => [{ slug: 'built' }];

export default async function Page({ params }) {
  return <p>post {(await params).slug}</p>;
}
