// A prerendered path of a dynamic handler answers to every method.
export const dynamic = 'force-static';
export const generateStaticParams = () => [{ id: 'a' }];

export const GET = async (request, { params }) => Response.json(await params);
