export async function GET(request, { params }) {
  return Response.json({ params: await params, query: Object.fromEntries(new URL(request.url).searchParams) });
}
