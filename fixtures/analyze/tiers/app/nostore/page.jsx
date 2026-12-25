export default async function NoStore() {
  const res = await fetch('http://127.0.0.1:1/', { cache: 'no-store' });
  return <p>{res.status}</p>;
}
