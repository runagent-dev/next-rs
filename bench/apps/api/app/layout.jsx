export const metadata = { title: 'api' };

export default function Layout({ children }) {
  return (
    <html lang="en">
      <body>
        <header>api</header>
        <main>{children}</main>
      </body>
    </html>
  );
}
