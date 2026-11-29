use silt_lua::{Compiler, Lua};

// The interactive REPL lives only in this binary package, never the library.
mod repl;

fn main() {
    let mut args: Vec<String> = std::env::args().collect();
    // `--theme <name>` (REPL colours) may appear anywhere
    let theme = match args.iter().position(|a| a == "--theme") {
        Some(i) if i + 1 < args.len() => {
            let t = args.remove(i + 1);
            args.remove(i);
            Some(t)
        }
        _ => None,
    };
    {
        // cli(source_in, &mut global);

        // match cli(source_in, &mut global) {
        //     value::Value::Nil => {}
        //     v => println!("{}", v),
        // }
        // println!(">");

        // loop {
        //     let mut line = String::new();
        //     if let Ok(_) = std::io::stdin().read_line(&mut line) {
        //         let s = line.trim();
        //         match cli(s, &mut global) {
        //             value::Value::Nil => {}
        //             v => println!("{}", v),
        //         }
        //         println!(">");
        //     }
        // }

        // println!("Hello, world!");
        // let source = r#"
        // abc
        // abc2
        // bc=5--hi there
        // a=1
        // b=2
        // c=a+b
        // d='hello'
        // e="world"
        // f=[[multi
        // line]]
        // print(c)
        // if a==1 then
        // a=2
        // end
        // print(a)
        // let source_in =
        // "#;
        // let source_in = r#"
        // a=1
        // while a < 10_000_00 do
        //     a = a + 1
        // end
        // print a
        // "#;

        //benchmark
        // let source_in = r#"
        // start=clock()
        // i=1
        // a="a"
        // while i < 100_000 do
        //     i = i +1
        //     a = a .. "1"
        // end
        // elapsed=clock()-start
        // print "done"
        // print elapsed
        // elapsed
        // "#;

        // func test
        // let source_in = r#"

        // n=1
        // function b(h) print 'b'..n n=h print 'c'..n end

        // function a() print 'e'..n  n=3 print 'f'..n b(10) print 'g'..n end

        // print 'a'..n
        // b(9)
        // print 'd'..n
        // a()
        // print 'h'.. n
        // "#;

        // thrice
        //     let source_in = r#"

        // function thrice(fn)
        // for i = 1,  1 do
        //     fn(i)
        // end
        // end

        // thrice(function(i) print("p "..i) end)
        // "#;

        //     let source_in = r#"
        //     function create_counter()
        //     local count = 0
        //     return function()
        //         count = count + 1
        //         print(count)
        //         return count
        //     end
        // end

        // local counter = create_counter()
        // counter()
        // counter()
        //     "#;
        // let source_in = r#"
        // function echo(n)
        // print("x"..n)
        // return 2
        // end

        // echo(2)
        // print("y"..2)

        // --print(echo(echo(1)+echo(2)) + echo(echo(4)+echo(5)) )
        // "#;
        // let source_in = r#" 4*-6*(3 * 7 + 5) + 2 * 9"#;

        //     let source_in = r#"
        //     do
        //     local a=1
        //     if true then
        //         local b=2
        //         print(a)
        //     end
        //     print(b)
        // end
        //     "#;

        //     let source_in = r#"
        // "#;

        // panic!("test");

        // fibonaci
        // let source_in = r#"
        // a=0
        // b=1
        // while a < 10000 do
        //     b+=temp
        //     print a
        //     temp=a
        //     a=b
        // end
        // "#;
        // let source_in = "local a= 'test'..'1' a='now' sprint a"; // sprint 1+8";
        // let source_in = "local a= -5+6";
        //     let source_in = r#"!(5-4 > 3*2 == !nil)"#;
        //     let source_in = "!nil==!false";

        //     let source_in = r#"
        // local a="test"
        // local b="t"
        // sprint b
        //  b="a"
        //  sprint b
        // b=a.."working"
        // sprint b
        //  "#;

        //     let source_in = r#"
        //  local a=2
        //  local b=1
        //  a*b=5
        //  sprint ab
        //  "#;
        //     let source_in = r#"
        // do
        // local a=1
        // a=3+4
        // sprint a
        // end
        // sprint a
        // "#;
        //     let source_in = r#"
        // do
        // local a=3
        // sprint a
        // end
        // sprint a
        // "#;
        //     // REMEMBER 10,000,000 takes about ~6.47 seconds
        //     let source_in = r#"
        // do
        // local a=1
        // while a<= 10_000_000 do
        //     a=a+1
        // end
        //     sprint a
        // end
        // "#;

        //     let source_in = r#"
        // "#;

        //     let source_in = r#"
        //     function fib(n)
        //         if n <= 1 then
        //         return n
        //         else
        //             return fib(n-1) + fib(n-2)
        //         end
        //     end
        //     -- return fib(21)

        //     for i = 1, 35 do
        //         sprint i..":"..fib(i)
        //     end
        // "#;

        //     let source_in = r#"
        // start=clock()
        // return 1000*(clock() - start)
        // "#;
        //     let source_in = r#"
        // start=clock()
        // i=1
        // a="a"
        // while i < 10 do
        //     i = i +1
        //     a = a .. "1"
        // end
        // elapsed=clock()-start
        // print "done"
        // print ("elapsed: "..elapsed)
        // return elapsed
        // "#;
        //     let source_in = r#"
        // local d=5
        // function sum()
        // local a=1
        // local b=2
        // local c=3
        // return a+b+c+d+8
        // end

        // return sum()
        // "#;
    }
    // Source resolution:
    //   silt --help          (or -h)  print usage and exit
    //   silt --run "<lua>"   (or -r)  run the given string directly
    //   silt <path>                   run a lua file
    //   silt                          (debug builds) fall back to FALLBACK_FILE
    let file = match args.get(1).map(String::as_str) {
        Some("--help") | Some("-h") => {
            print_help();
            return;
        }
        Some("lsp") | Some("--lsp") => {
            // Run the JSON-RPC-over-stdio language server (for Neovim etc.).
            // Only stdout-as-protocol; gated behind the `lsp-server` feature.
            #[cfg(feature = "lsp-server")]
            {
                silt_lua::lsp::run_server();
                return;
            }
            #[cfg(not(feature = "lsp-server"))]
            {
                eprintln!(
                    "silt was built without the 'lsp-server' feature (on by default); \
                     reinstall with `cargo install --path cli`"
                );
                return;
            }
        }
        Some("repl") | Some("-i") | Some("--interactive") => {
            repl::run(theme);
            return;
        }
        Some("--run") | Some("-r") => {
            // Everything after the flag is the program. Joining args[2..] lets an
            // unquoted snippet still work, while a single quoted arg is unchanged.
            let src = args[2..].join(" ");
            if src.trim().is_empty() {
                println!("Usage: silt --run \"<lua source>\"");
                return;
            }
            src
        }
        Some(_) => {
            // `silt a.lua b.lua ...`: run each file in order, in one VM, each as
            // its own chunk named by its path (as Petrichor loads scripts/*.lua)
            std::process::exit(run_files(&args[1..]));
        }
        None => {
            repl::run(theme);
            return;
        }
    };
    let source_in = file.as_str();
    // let source_in = r#"
    // global g=2
    // function is1(n)
    //     if n==1 then
    //         return 'ye'
    //     else
    //         return 'naw'
    //     end
    // end
    // return is1(1)
    // "#;

    // let source_in = r#"
    // do
    // local a=5
    // sprint a
    // a=nil
    // sprint a
    // local b=5+6
    // 3+2
    // a=1+4 +b
    // sprint a
    // end
    // "#;
    // TODO should get about 100 million in a second for lua
    // let source_in = r#"
    // do
    // local a=1
    // for i=1, 10 do
    // a=i
    // end
    // sprint a
    // end
    // "#;

    // let mut compiler = Compiler::new();
    // let o = compiler.compile(source_in.to_string());

    // #[cfg(feature = "dev-out")]
    // o.chunk.print_chunk(None);
    // compiler.print_errors();

    // let source_in = r#"
    // local a={}
    // a.b=5
    // function adder(self,k,h)
    //     return self.b+k
    // end
    // function subber(self,k,h)
    //     return self.b-k
    // end
    // local mt={__add=adder,__sub=subber}
    // setmetatable(a,mt)
    // return a+7
    // "#;

    // let source_in = r#"
    //         local a= 1+2
    //         return a
    //         "#;
    // let source_in = r#"
    //         local a= {b=5,c=6}
    //         return a
    //         "#;
    // let source_in = r#"
    //     function test(a,b)
    //     return a+b
    //     end
    //     local x=4
    //     local z=6
    //     return test(x,z)
    //     "#;
    let mut compiler = Compiler::new_with_flags(true, true, false);
    let mut lua = Lua::new_with_standard();
    match lua.run(None,source_in, &mut compiler) {
        Ok(o) => {
            println!("-----------------");
            println!(">> {}", o);
        }
        Err(e) => {
            // e.iter().for_each(|e| println!("!!Err: {}", e));
            println!("!!Err: {}",e.to_string());
        }
    }
}

/// Run `paths` in order in one VM, like `lua` does a single file: return values
/// are ignored, and the first error goes to stderr and stops the run (exit 1).
fn run_files(paths: &[String]) -> i32 {
    let mut compiler = Compiler::new_with_flags(true, true, false);
    let mut lua = Lua::new_with_standard();
    for path in paths {
        let source = match std::fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("silt: cannot open {path}: {e}");
                return 1;
            }
        };
        if let Err(e) = lua.run(Some(path.as_str()), &source, &mut compiler) {
            eprintln!("silt: {}", e.to_string());
            return 1;
        }
    }
    0
}

fn print_help() {
    println!(
        "silt {} — a Lua interpreter in pure Rust

USAGE:
    silt [OPTIONS] [FILE...]

ARGS:
    <FILE...>          Lua scripts to run, in order, in one VM; each is its own
                       chunk, named by its path (none: start the REPL)

OPTIONS:
    -r, --run <LUA>    Run a Lua program string directly
    -i, repl           Start the interactive REPL
    --theme <NAME>     REPL colours: charm (default), dark, light, ocean, sunset
                       (or set SILT_THEME; NO_COLOR disables colour)
    -h, --help         Show this help
    lsp                Run the language server

EXAMPLES:
    silt
    silt script.lua
    silt lib.lua game.lua tests.lua
    silt --run \"return 1 + 2\"
    silt -r 'print(\"hello\")'

Files run like `lua`'s: return values are ignored, and an error goes to stderr
and exits with status 1. With --run, the returned value is printed after a
separator line.",
        env!("CARGO_PKG_VERSION")
    );
}

// fn cli(source: &str, global: &mut environment::Environment) -> value::Value {
//     println!("-----------------");
//     let mut lexer = lexer::Lexer::new(source.to_owned());
//     let mut t: Vec<TokenResult> = lexer.collect();
//     let mut erronious = false;
//     let mut tokens = vec![];
//     let mut locations = vec![];
//     t.drain(..).enumerate().for_each(|(i, res)| match res {
//         Ok(t) => {
//             let p = t.1;
//             println!("|{}:{}| {}", p.0, p.1, t.0);

//             tokens.push(t.0);
//             locations.push(t.1);
//         }
//         Err(e) => {
//             erronious = true;
//             println!("|!! {}", e)
//         }
//     });

//     if !erronious {
//         let mut parser = crate::parser::parser::Parser::new(tokens, locations, global);
//         println!("|----------------");
//         let mut statements = parser.parse();
//         statements
//             .iter()
//             .enumerate()
//             .for_each(|(i, e)| println!("| {} {}", i, e));
//         // println!("{}", exp);
//         // let val = parser.evaluate(exp);
//         let err = parser.get_errors();
//         if err.len() > 0 {
//             println!("|----------------");
//             println!("Parse Errors:");
//             err.iter().for_each(|e| println!("{}", e));
//             println!("-----------------");
//         } else {
//             println!("-----------------");
//             let mut resolver = crate::resolver::Resolver::new();
//             resolver.process(&mut statements);
//             let res = crate::interpreter::execute(global, &statements);
//             match res {
//                 Ok(v) => {
//                     println!("");
//                     return v;
//                 }
//                 Err(e) => {
//                     println!("| Runtime Errors:");
//                     println!("| {}", e);
//                     println!("-----------------");
//                 }
//             }
//         }
//     }

//     println!("");
//     value::Value::Nil
// }
