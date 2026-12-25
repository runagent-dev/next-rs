import { posts } from '../../lib/posts';

export default async function Search({ searchParams }) {
  const { q = '' } = await searchParams;
  const found = posts.filter((p) => p.title.includes(q)).slice(0, 20);
  return <ol>{found.map((p) => <li key={p.id}><b>{p.title}</b> {p.body.slice(0, 100)}</li>)}</ol>;
}
