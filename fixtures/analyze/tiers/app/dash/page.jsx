import { cookies } from 'next/headers';
import Counter from '../../components/counter';

export default async function Dash() {
  const jar = await cookies();
  return <Counter start={jar.getAll().length} />;
}
