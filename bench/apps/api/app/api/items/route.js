const items = Array.from({ length: 100 }, (_, id) => ({ id, name: `Item ${id}`, tags: ['a', 'b'], price: id * 3 }));

export function GET(request) {
  const limit = Number(new URL(request.url).searchParams.get('limit') ?? 20);
  return Response.json({ items: items.slice(0, limit) });
}
