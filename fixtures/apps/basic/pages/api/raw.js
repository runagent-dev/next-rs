// The headers in the two forms that few apps read.
export default (req, res) => res.json({ raw: req.rawHeaders, distinct: Object.keys(req.headersDistinct) });
