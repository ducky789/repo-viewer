# GitHub Linguist, run by repo-viewer (SPEC §8.6.2, §12.4).
#
#   ruby -e <this script> table
#     Print every language and the index Linguist::Language[] looks names up in,
#     as one JSON object, then exit.
#   ruby -e <this script> repo <git dir>
#     Open the repository, print {"ok":true}, then answer one JSON request per
#     line on stdin with one JSON line on stdout:
#       {"op":"stats","commit":C}            -> {"languages":{NAME:BYTES},
#                                               "files":{NAME:[PATH]}}
#       {"op":"detect","commit":C,"path":P,"oid":O,"mode":M}
#                                            -> {"language":NAME or null}
#     A failed request answers {"error":MESSAGE}.

require 'json'

$stdout.sync = true

def reply(value)
  $stdout.puts(JSON.generate(value))
end

begin
  require 'linguist'
  require 'rugged'
rescue LoadError => e
  reply({ 'error' => "cannot load Linguist: #{e.message}" })
  exit 1
end

case ARGV[0]
when 'table'
  languages = Linguist::Language.all.map do |lang|
    {
      'name' => lang.name,
      'color' => lang.color,
      'aliases' => lang.aliases,
      'tm_scope' => lang.tm_scope,
      'ace_mode' => lang.ace_mode,
      'codemirror_mode' => lang.codemirror_mode,
    }
  end
  index = Linguist::Language.instance_variable_get(:@index).transform_values(&:name)
  reply({ 'version' => Linguist::VERSION, 'languages' => languages, 'index' => index })
when 'repo'
  begin
    rugged = Rugged::Repository.new(ARGV[1])
  rescue StandardError => e
    reply({ 'error' => "cannot open the repository: #{e.message}" })
    exit 1
  end
  source = Linguist::Source::RuggedRepository.new(rugged)
  reply({ 'ok' => true })
  $stdin.each_line do |line|
    response =
      begin
        req = JSON.parse(line)
        case req['op']
        when 'stats'
          repo = Linguist::Repository.new(source, req['commit'])
          { 'languages' => repo.languages, 'files' => repo.breakdown_by_file }
        when 'detect'
          # .gitattributes (linguist-language etc.) are read from this commit.
          source.set_attribute_source(req['commit'])
          blob = Linguist::LazyBlob.new(source, req['oid'], req['path'], req['mode'])
          { 'language' => blob.language&.name }
        else
          { 'error' => "unknown op #{req['op'].inspect}" }
        end
      rescue StandardError => e
        { 'error' => "#{e.class}: #{e.message}" }
      end
    reply(response)
  end
else
  reply({ 'error' => 'usage: table | repo <git dir>' })
  exit 2
end
