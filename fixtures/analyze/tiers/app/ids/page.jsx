import { nanoid } from 'nanoid';

export const dynamic = 'force-dynamic';

export default function Ids() {
  return <p>{nanoid()}</p>;
}
