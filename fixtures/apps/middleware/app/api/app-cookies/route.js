import { cookies } from 'next/headers';

export async function GET() {
  const all = await cookies();
  all.set('app', '1');
  return Response.json(all.getAll());
}
