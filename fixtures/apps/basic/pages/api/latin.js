export default function handler(req, res) {
  res.setHeader('x-name', 'é');
  res.setHeader('content-disposition', 'attachment; filename="é.txt"');
  res.end('é');
}
