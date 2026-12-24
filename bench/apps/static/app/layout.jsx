export const metadata = { title: 'static' };

export default function Layout({ children }) {
  return (
    <html lang="en">
      <body>
        <header>static</header>
        <main>{children}</main>
      </body>
    </html>
  );
}
