import { cookies, headers } from 'next/headers';

// What the page sees of the request after the middleware.
export default async function Page({ searchParams }) {
  const seen = Object.fromEntries([...(await headers())].filter(([name]) => /^x-(?!forwarded)|^accept-language$/.test(name)).sort());
  const cookie = (await cookies()).getAll().map(({ name, value }) => `${name}=${value}`);
  return <pre>{JSON.stringify({ seen, cookie, query: await searchParams })}</pre>;
}
