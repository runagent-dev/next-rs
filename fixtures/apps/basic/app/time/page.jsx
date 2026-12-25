// Static: the value changes only when the page is revalidated.
export default function Time() {
  return <p id="time">{`t=${Date.now()}`}</p>;
}
