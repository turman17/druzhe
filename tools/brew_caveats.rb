# Adds a `caveats` method, which `brew install` prints at the end, to the formula dist
# generated (dist has no setting for it). Run by .github/workflows/publish-homebrew.yml.
#   ruby tools/brew_caveats.rb Formula/druzhe.rb distribution/homebrew-caveats.txt
formula, caveats = ARGV
src = File.read(formula)
exit if src.include?("def caveats")
body = File.read(caveats).lines.map { |l| l.strip.empty? ? "\n" : "      #{l}" }.join
method = "\n  def caveats\n    <<~EOS\n#{body}    EOS\n  end\n"
last = src.rindex(/^end\s*\z/) or abort "#{formula}: no closing end"
File.write(formula, src[0...last].rstrip + "\n" + method + src[last..])
