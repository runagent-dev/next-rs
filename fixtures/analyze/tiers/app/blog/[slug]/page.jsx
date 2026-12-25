import { Title } from '../../../components/title';

export default async function Post({ params }) {
  const { slug } = await params;
  return <Title text={slug} />;
}
