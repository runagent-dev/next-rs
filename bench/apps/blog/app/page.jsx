import Link from 'next/link';
import { posts } from '../lib/posts';

export const revalidate = 5;

export default () => <ul>{posts.map((p) => <li key={p.id}><Link href={`/post/${p.id}`}>{p.title}</Link></li>)}</ul>;
