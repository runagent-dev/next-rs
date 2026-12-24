import Document, { Head, Html, Main, NextScript } from 'next/document';

export default class MyDocument extends Document {
  static async getInitialProps(ctx) {
    if (ctx.query?.document) throw new Error('thrown by the document');
    return Document.getInitialProps(ctx);
  }

  render() {
    return <Html><Head /><body><Main /><NextScript /></body></Html>;
  }
}
