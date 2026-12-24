import { cookies, headers } from 'next/headers';

export default async function Dash() {
  const user = (await cookies()).get('user')?.value ?? 'nobody';
  return (
    <p>
      {user} via {(await headers()).get('x-test') ?? 'none'}
    </p>
  );
}
