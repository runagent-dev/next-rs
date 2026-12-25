export const dynamicParams = false;
export const generateStaticParams = () => ['404', '500', 'a'].map((slug) => ({ slug }));

export default async ({ params }) => <p>slug {(await params).slug}</p>;
