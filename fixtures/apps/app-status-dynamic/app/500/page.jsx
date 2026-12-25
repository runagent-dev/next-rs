import { headers } from 'next/headers';

export default async () => <p>a page at /500 for {(await headers()).get('host')}</p>;
