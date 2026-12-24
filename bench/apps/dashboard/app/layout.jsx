export const metadata = { title: 'dashboard' };

export default function Layout({ children }) {
  return (
    <html lang="en">
      <body>
        <header>dashboard</header>
        <main>{children}</main>
      </body>
    </html>
  );
}
