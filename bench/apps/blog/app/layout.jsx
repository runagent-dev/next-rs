export const metadata = { title: 'blog' };

export default function Layout({ children }) {
  return (
    <html lang="en">
      <body>
        <header>blog</header>
        <main>{children}</main>
      </body>
    </html>
  );
}
