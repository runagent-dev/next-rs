export const dynamic = 'force-static';
export const GET = () => Response.json({ ok: true }, { headers: { vary: 'Origin' } });
