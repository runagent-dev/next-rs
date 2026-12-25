export default async function Post({ params, searchParams }) {
  return (
    <pre>{JSON.stringify({ params: await params, query: await searchParams })}</pre>
  );
}
