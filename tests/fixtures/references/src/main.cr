require "./model"

def render(row)
  row.play
  row.title
  row.label
end

track = Track.new
track.play
track.title
track.label
render(track)
Noise.new.title
Noise.new.play
