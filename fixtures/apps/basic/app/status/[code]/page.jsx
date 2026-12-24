import { notFound, redirect } from 'next/navigation';

export const generateStaticParams = () => [{ code: '404' }, { code: '307' }];

export default async function Status({ params }) {
  if ((await params).code === '404') notFound();
  redirect('/dash');
}
