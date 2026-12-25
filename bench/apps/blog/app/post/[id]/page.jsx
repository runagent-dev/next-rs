import { notFound } from 'next/navigation';
import { find } from '../../../lib/posts';

export const revalidate = 5;
export const generateStaticParams = () => [{ id: '0' }, { id: '1' }];

export default async function Post({ params }) {
  const post = await find((await params).id);
  if (!post) notFound();
  return <article><h1>{post.title}</h1><p>{post.body}</p></article>;
}
