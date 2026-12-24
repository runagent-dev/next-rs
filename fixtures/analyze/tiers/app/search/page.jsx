export default async function Search({ searchParams }) {
  const { q } = await searchParams;
  return <p>{q}</p>;
}
