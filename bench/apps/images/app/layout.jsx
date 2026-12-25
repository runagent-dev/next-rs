export const metadata = { title: 'images' };

export default function Layout({ children }) {
  return (
    <html lang="en">
      <body>
        <header>images</header>
        <main>{children}</main>
      </body>
    </html>
  );
}
